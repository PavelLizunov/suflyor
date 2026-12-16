pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons
import qs.Commons as Commons
import "controls" as C

// SettingsWindow tab 11, Linux branches. The frame, not this tab, owns scrolling.
Column {
  id: root
  property var win: null
  property var service: null
  readonly property int provider: p("ai-provider-index", 0)
  readonly property bool llamaInstalled: p("llama-installed", false)
  readonly property bool managed: p("managed-local-server", false)
  readonly property bool customActive: p("ai-local-custom-active", false)
  readonly property int modelProfile: p("ai-local-model-profile-index", 1)
  readonly property bool legacyPresent: p("legacy-model-present", false)
  readonly property bool fallbackPresent: p("fallback-model-present", false)
  readonly property bool qualityPresent: p("quality-model-present", false)
  readonly property bool installing: p("local-ai-installing", false)
  readonly property bool qualityDownloading: p("quality-downloading", false)
  readonly property bool modelSwitching: p("model-switching", false)
  readonly property bool visionDownloading: p("vision12b-downloading", false)
  readonly property bool engineUpdating: p("engine-updating", false)
  readonly property bool builtinBusy: installing || qualityDownloading || modelSwitching || visionDownloading || engineUpdating || p("model-speed-running", false)
  readonly property bool strataBusy: p("strata-busy", false)
  readonly property bool idle: !builtinBusy && !strataBusy
  readonly property var catalogueRows: p("catalogue-rows", [])
  readonly property string query: p("model-search", "")
  readonly property bool installedOnly: p("models-installed-only", false)
  readonly property bool searching: p("found-models-searching", false)
  readonly property int unavailableCount: p("unavailable-model-count", 0)
  property bool catalogueOpen: true
  Connections {
    target: root.service
    function onModelCatalogueRequested() { root.catalogueOpen = true }
  }

  // Mirror the Slint changed handlers. RemoteWindow.rev also changes for output
  // rows and progress ticks, so compare only the inputs that affect the list.
  readonly property string catalogueInputs: JSON.stringify([
    query, installedOnly, p("show-unavailable-models", false), provider, modelProfile,
    llamaInstalled, fallbackPresent, legacyPresent, qualityPresent, p("quality-vision-present", false),
    p("strata-running", false), p("strata-hardware-fits", false), customActive,
    installing, qualityDownloading, p("local-download-profile", -1), visionDownloading,
    p("local-strata-job", -1), strataBusy, modelSwitching
  ])
  function refreshCatalogue() { root.call("catalogue-state-changed") }
  onCatalogueInputsChanged: Qt.callLater(root.refreshCatalogue)
  readonly property bool codexBusy: p("codex-auth-busy", false) || p("codex-models-busy", false)
  readonly property string installStatus: p("local-ai-status", "")
  readonly property string qualityStatus: p("quality-status", "")
  readonly property string visionStatus: p("vision12b-status", "")
  readonly property string strataStatus: p("strata-status", "")
  property string strataFolder: ""
  height: implicitHeight
  padding: Style.space(20)
  topPadding: 0
  spacing: Style.space(10)

  function p(name, fallback) { return root.win ? root.win.prop(name, fallback) : fallback }
  function tr(msgid, args) { return root.service ? root.service.tr(msgid, args || []) : "" }
  function set(name, value) {
    if (root.win && root.service) root.service.client.set(root.win.winId, name, value)
  }
  function call(name, args) {
    if (root.win && root.service) root.service.client.call(root.win.winId, name, args || [])
  }
  function openP100() {
    if (!root.win || !root.service) return
    const client = root.service.client
    client.call(root.win.winId, "open-wizard-clicked", [], function(value, error) {
      const wizard = client.first("WizardWindow")
      if (!error && wizard && wizard.prop("p100-available", false) && !wizard.prop("setup-busy", false)
          && !wizard.prop("p100-mode", false) && wizard.prop("automatic-phase", 0) === 0) {
        client.set(wizard.winId, "step", 0)
        client.call(wizard.winId, "p100-open", [])
      }
    })
  }
  function choose(name, value, callback, argument) {
    root.set(name, value)
    root.call(callback, [argument === undefined ? value : argument])
  }
  onWinChanged: Qt.callLater(root.refreshCatalogue)

  // A saved single-line field, with only its adjacent action kept compact.
  component SavedField: C.SettingsFieldRow {
    id: field
    required property string propertyName
    required property string callbackName
    property string placeholder: ""
    property string buttonText: root.tr("Save")
    property bool secret: false
    property bool clearAfterSave: false
    C.SettingsLineEdit {
      Layout.fillWidth: true
      Layout.minimumWidth: 0
      text: root.p(field.propertyName, "")
      placeholderText: field.placeholder
      password: field.secret
      onTextEdited: root.set(field.propertyName, text)
    }
    C.SettingsButton {
      compact: true
      iconName: "check"
      text: field.buttonText
      onClicked: {
        root.call(field.callbackName, [root.p(field.propertyName, "")])
        if (field.clearAfterSave) root.set(field.propertyName, "")
      }
    }
  }

  component Reasoning: C.WrapBlock {
    id: reasoning
    required property string propertyName
    required property string callbackName
    C.SettingsCaption { text: root.tr("Reasoning effort:"); font.pixelSize: Style.font.bodySmall }
    C.SettingsComboBox {
      model: [root.tr("Model default"), root.tr("Off — answer at once"), root.tr("Minimal"), root.tr("Low"), root.tr("Medium"), root.tr("High")]
      currentIndex: root.p(reasoning.propertyName, 0)
      onSelected: function(index) { root.choose(reasoning.propertyName, index, reasoning.callbackName) }
    }
    C.SettingsCaption {
      text: root.tr("Sent with every request. «Off — answer at once» makes thinking models such as Gemini answer without reasoning first; a server that does not know the setting may reject requests — choose «Model default» then.")
    }
  }

  ServerConnection {
    width: Math.max(0, root.width - root.padding * 2)
    view: root
  }
  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    title: root.tr("Now answering")
    C.SettingsCaption { text: root.p("now-title", ""); color: Commons.Color.foreground; font.pixelSize: Style.font.body; font.bold: true }
    C.SettingsCaption { text: root.p("now-detail", "") }
    Rectangle {
      id: nowPill
      visible: root.provider === 1
      readonly property int nowState: root.strataBusy || (root.builtinBusy && !root.p("model-speed-running", false)) ? 2 : root.p("now-state", 4)
      readonly property color tone: nowState === 1 ? Commons.Color.accent : nowState === 2 || nowState === 3 ? Commons.Color.urgent : Commons.Color.muted
      width: parent.width
      height: pillText.implicitHeight + Style.space(8)
      radius: Style.cornerRadius
      color: Qt.alpha(tone, 0.12)
      C.SettingsCaption {
        id: pillText
        x: Style.space(4)
        y: Style.space(4)
        width: parent.width - Style.space(8)
        text: root.tr(nowPill.nowState === 1 ? "Working" : nowPill.nowState === 2 ? "Starting/Loading" : nowPill.nowState === 3 ? "Not answering" : nowPill.nowState === 4 ? "Not set up" : nowPill.nowState === 5 ? "Configured" : "Checking…")
        color: nowPill.tone
      }
    }
    C.SettingsButton { visible: root.provider === 1; text: root.tr("Check"); enabled: root.idle; onClicked: root.call("ai-local-test-clicked") }
    C.StatusLine { visible: root.provider === 1 && text !== ""; text: root.p("ai-local-test-result", "") }
    C.StatusLine { text: root.p("now-notice", ""); tone: "warning" }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsButton {
      text: root.tr(root.catalogueOpen ? "Hide model catalogue" : "Models on this PC")
      onClicked: root.catalogueOpen = !root.catalogueOpen
    }
    C.StatusLine { text: root.p("local-choice-status", ""); tone: "accent" }
    C.WrapBlock {
      visible: root.catalogueOpen
      C.StatusLine { text: root.p("local-hardware-line", ""); tone: "muted" }
      C.SettingsFieldRow {
        C.SettingsLineEdit {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          placeholderText: root.tr("Search models…")
          text: root.query
          onTextEdited: root.set("model-search", text)
        }
        C.SettingsButton {
          compact: true
          text: root.tr("Search again")
          enabled: !root.searching
          onClicked: root.call("catalogue-refresh")
        }
      }
      C.SettingsFieldRow {
        C.DarkCheck {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          text: root.tr("Installed only")
          checked: root.installedOnly
          onToggled: function(checked) { root.set("models-installed-only", checked) }
        }
        C.SettingsButton {
          compact: true
          text: root.tr("Clear filters")
          enabled: root.query !== "" || root.installedOnly || root.p("show-unavailable-models", false)
          onClicked: {
            root.set("model-search", "")
            root.set("models-installed-only", false)
            root.set("show-unavailable-models", false)
          }
        }
      }
      C.SettingsButton {
        visible: root.p("hub-search-available", false)
        text: root.tr("Find a specific local model")
        enabled: root.idle
        onClicked: root.call("open-model-search", [root.query])
      }
      C.StatusLine { text: root.p("catalogue-note", ""); tone: "muted" }
      C.SettingsCaption { visible: root.searching; text: root.tr("Looking for models on this PC…") }
      C.SettingsCaption {
        visible: !root.searching && root.catalogueRows.length === 0
        text: root.tr("No models match this filter.")
      }
      // The daemon maps indices to actions. Never re-sort or filter rows here.
      Repeater {
        model: root.catalogueRows
        delegate: C.WrapBlock {
          id: entry
          required property var modelData
          required property int index
          readonly property int job: modelData.job
          C.SectionTitle {
            visible: entry.modelData.section !== ""
            text: entry.modelData.section.toUpperCase()
          }
          C.LocalModelRow {
            service: root.service
            title: entry.modelData.title
            detail: entry.job === 1 ? root.installStatus : entry.job === 2 ? root.qualityStatus
              : entry.job === 3 ? root.visionStatus : entry.job === 4 ? root.strataStatus : entry.modelData.detail
            active: entry.modelData.active
            action: entry.modelData.action
            actionEnabled: entry.modelData.enabled && root.idle
            busy: entry.job !== 0
            progressVisible: entry.job >= 1 && entry.job <= 3
            progress: root.p(entry.job === 1 ? "local-ai-progress" : "quality-progress", 0)
            onActionClicked: root.call("catalogue-row-use", [entry.index])
            onCancelClicked: root.call("cancel-local-ai-clicked")
          }
        }
      }
      C.DarkCheck {
        visible: root.unavailableCount > 0 && !root.installedOnly && root.query === ""
        text: root.tr("Show unavailable models ({})", [root.unavailableCount])
        checked: root.p("show-unavailable-models", false)
        onToggled: function(checked) { root.set("show-unavailable-models", checked) }
      }
    }
  }

  C.SettingsButton {
    text: root.tr("Set up this computer")
    enabled: root.idle
    onClicked: root.call("open-wizard-clicked")
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    title: root.tr("Model storage")
    C.SettingsCaption {
      text: root.tr("Choose the Suflyor model folder on any mounted disk. AI, speech models and voices use it after restarting Suflyor. Existing files are not moved.")
    }
    C.SettingsLineEdit {
      text: root.p("models-directory", "")
      placeholderText: root.tr("Absolute model folder path; empty uses the default locations")
      onTextEdited: root.set("models-directory", text)
    }
    C.SettingsButtonsRow {
      C.SettingsButton {
        text: root.tr("Save")
        enabled: root.idle
        onClicked: root.call("models-directory-save", [root.p("models-directory", "")])
      }
      C.SettingsButton {
        text: root.tr("Choose folder…")
        enabled: root.idle
        onClicked: root.call("models-directory-browse")
      }
    }
    C.StatusLine { text: root.tr(root.p("models-directory-status", "")) }
    C.SettingsCaption {
      text: root.tr("For existing Strata weights, select the parent of Strata-data here. The Strata folder below is for an installed engine, not weights alone.")
    }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsCaption { text: root.tr("Where answers come from"); font.pixelSize: Style.font.bodySmall }
    C.SettingsComboBox {
      model: [root.tr("Your server or bridge (OpenAI-compatible)"), root.tr("Model on this PC"), root.tr("OpenAI API (Responses)"), root.tr("Anthropic API (Messages)"), root.tr("ChatGPT via Codex (experimental)")].concat(root.provider === 5 ? [root.tr("Ninitux P100")] : [])
      currentIndex: root.provider
      onSelected: function(index) {
        if (index !== root.provider) root.choose("ai-provider-index", index, "ai-provider-changed")
      }
    }
    C.SettingsSeparator {}

    C.WrapBlock {
      visible: root.provider === 0
      C.SectionTitle { text: root.tr("Cloud bridge") }
      C.SettingsCaption { text: root.tr("Bearer token:") + " " + root.p("ai-bearer-status", ""); font.pixelSize: Style.font.bodySmall }
      SavedField {
        propertyName: "ai-bearer-input"
        callbackName: "ai-bearer-save"
        placeholder: root.tr("paste new bearer token then Save")
        secret: true
        clearAfterSave: true
      }
      C.SettingsCaption { text: root.tr("Base URL (Claude bridge endpoint):"); font.pixelSize: Style.font.bodySmall }
      SavedField {
        propertyName: "ai-base-url-input"
        callbackName: "ai-base-url-save"
        placeholder: root.tr("http://your.bridge.host:PORT/v1")
      }
      C.SettingsCaption { text: root.tr("AI model (Claude full ID):"); font.pixelSize: Style.font.bodySmall }
      C.SettingsFieldRow {
        C.SettingsComboBox {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          model: root.p("ai-models", [])
          currentIndex: root.p("ai-model-index", 0)
          onSelected: function(index) { root.choose("ai-model-index", index, "ai-model-selected", model[index]) }
        }
        C.SettingsButton {
          compact: true
          iconName: "refresh"
          text: root.tr("refresh")
          onClicked: root.call("ai-models-refresh")
        }
      }
      C.SettingsCaption {
        visible: root.p("ai-models", []).length === 0
        text: root.tr("No models found — check the bridge URL/token, then press refresh.")
      }
      Reasoning { propertyName: "ai-reasoning-index"; callbackName: "ai-reasoning-changed" }
      C.SettingsButton { iconName: "diag"; text: root.tr("Test AI bridge connection"); onClicked: root.call("ai-bridge-test-clicked") }
      C.StatusLine { text: root.p("ai-bridge-test-result", ""); tone: "accent" }
      C.DarkCheck {
        text: root.tr("Prompt-caching (experimental — needs bridge support)")
        checked: root.p("ai-prompt-cache", false)
        onToggled: function(checked) { root.choose("ai-prompt-cache", checked, "ai-prompt-cache-changed") }
      }
      C.SettingsCaption {
        text: root.tr("Marks the system prompt as cacheable for faster repeat asks. If your bridge rejects it (AI stops answering), turn this back off.")
      }
    }

    C.WrapBlock {
      visible: root.provider === 2
      C.SectionTitle { text: root.tr("OpenAI Responses API") }
      C.SettingsCaption { text: root.tr("API key:") + " " + root.p("openai-key-status", ""); font.pixelSize: Style.font.bodySmall }
      SavedField {
        propertyName: "openai-key-input"
        callbackName: "openai-key-save"
        placeholder: root.tr("paste OpenAI API key")
        secret: true
        clearAfterSave: true
      }
      C.SettingsCaption { text: root.tr("Stored in a user-only local credentials file and excluded from configuration exports.") }
      SavedField {
        propertyName: "openai-base-url-input"
        callbackName: "openai-base-url-save"
        placeholder: root.tr("https://api.openai.com/v1")
        buttonText: root.tr("Save URL")
      }
      SavedField {
        propertyName: "openai-model-input"
        callbackName: "openai-model-save"
        placeholder: root.tr("OpenAI model ID")
        buttonText: root.tr("Save model")
      }
      Reasoning { propertyName: "openai-reasoning-index"; callbackName: "openai-reasoning-changed" }
      C.SettingsButton { iconName: "diag"; text: root.tr("Test OpenAI connection"); onClicked: root.call("ai-bridge-test-clicked") }
      C.StatusLine { text: root.p("ai-bridge-test-result", ""); tone: "accent" }
    }

    C.WrapBlock {
      visible: root.provider === 3
      C.SectionTitle { text: root.tr("Anthropic Messages API") }
      C.SettingsCaption { text: root.tr("API key:") + " " + root.p("anthropic-key-status", ""); font.pixelSize: Style.font.bodySmall }
      SavedField {
        propertyName: "anthropic-key-input"
        callbackName: "anthropic-key-save"
        placeholder: root.tr("paste Anthropic API key")
        secret: true
        clearAfterSave: true
      }
      C.SettingsCaption { text: root.tr("Stored in a user-only local credentials file and excluded from configuration exports.") }
      SavedField {
        propertyName: "anthropic-base-url-input"
        callbackName: "anthropic-base-url-save"
        placeholder: root.tr("https://api.anthropic.com/v1")
        buttonText: root.tr("Save URL")
      }
      SavedField {
        propertyName: "anthropic-model-input"
        callbackName: "anthropic-model-save"
        placeholder: root.tr("Anthropic model ID")
        buttonText: root.tr("Save model")
      }
      C.SettingsButton { iconName: "diag"; text: root.tr("Test Anthropic connection"); onClicked: root.call("ai-bridge-test-clicked") }
      C.StatusLine { text: root.p("ai-bridge-test-result", ""); tone: "accent" }
      C.DarkCheck {
        text: root.tr("Prompt caching")
        checked: root.p("ai-prompt-cache", false)
        onToggled: function(checked) { root.choose("ai-prompt-cache", checked, "ai-prompt-cache-changed") }
      }
    }

    C.WrapBlock {
      visible: root.provider === 4
      C.SectionTitle { text: root.tr("Codex safe models (ChatGPT subscription)") }
      C.SettingsCaption { text: root.tr("Uses the official local Codex app-server. Codex owns the ChatGPT login and stores tokens; suflyor never reads them.") }
      C.StatusLine { text: root.p("codex-auth-status", "") }
      C.SettingsButtonsRow {
        C.SettingsButton {
          text: root.tr(root.p("codex-auth-busy", false) ? "Connecting..." : "Connect ChatGPT")
          enabled: !root.codexBusy
          onClicked: root.call("codex-connect-clicked")
        }
        C.SettingsButton { text: root.tr("Disconnect"); onClicked: root.call("codex-disconnect-clicked") }
      }
      C.SettingsCaption { text: root.tr("Account model:"); font.pixelSize: Style.font.bodySmall }
      C.SettingsFieldRow {
        C.SettingsComboBox {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          model: root.p("codex-model-labels", [])
          currentIndex: root.p("codex-model-index", 0)
          enabled: !root.codexBusy
          onSelected: function(index) { root.choose("codex-model-index", index, "codex-model-selected") }
        }
        C.SettingsButton {
          compact: true
          text: root.tr(root.p("codex-models-busy", false) ? "loading..." : "refresh")
          enabled: !root.codexBusy
          onClicked: root.call("codex-models-refresh")
        }
      }
      C.SettingsCaption { text: root.tr("Reasoning effort:"); font.pixelSize: Style.font.bodySmall }
      C.SettingsComboBox {
        model: root.p("codex-reasoning-labels", [])
        currentIndex: root.p("codex-reasoning-index", 0)
        enabled: !root.codexBusy && model.length > 0
        onSelected: function(index) { root.choose("codex-reasoning-index", index, "codex-reasoning-selected") }
      }
      C.SettingsCaption { visible: root.p("codex-models-busy", false); text: root.tr("Loading account models...") }
      C.SettingsCaption {
        visible: !root.p("codex-models-busy", false) && root.p("codex-model-labels", []).length === 0
        text: root.tr("No account models are available. Sign in or refresh.")
      }
      C.StatusLine { text: root.p("codex-rate-status", ""); tone: "muted" }
      C.WrapBlock {
        visible: root.p("codex-login-url", "") !== "" && root.p("codex-user-code", "") !== ""
        C.SettingsCaption {
          text: root.tr("Code:") + " " + root.p("codex-user-code", "")
          color: Commons.Color.accent
          font.pixelSize: Style.font.body
          font.bold: true
        }
        C.SettingsButtonsRow {
          C.SettingsButton {
            text: root.tr("Open sign-in page")
            onClicked: root.call("codex-open-signin-clicked", [root.p("codex-login-url", "")])
          }
          C.SettingsButton {
            text: root.tr("Copy code")
            Accessible.name: root.tr("Copy one-time code")
            enabled: root.p("codex-user-code", "") !== ""
            onClicked: root.call("codex-copy-code-clicked", [root.p("codex-user-code", "")])
          }
        }
      }
      C.StatusLine { text: root.p("codex-copy-status", "") }
      C.StatusLine {
        text: root.tr("Experimental safe mode: the model is pinned; model-command file and network access are denied, and unexpected tools are stopped.")
        tone: "warning"
      }
      C.SettingsCaption { text: root.tr("OpenCode or Qwen belong under Custom OpenAI-compatible bridge only when they expose a compatible inference endpoint.") }
    }

    C.WrapBlock {
      visible: root.provider === 1
      C.SettingsCard {
        title: root.tr("Model speed")
        C.SettingsCaption { text: root.tr("Prefill reads the input; decode generates the answer. A synthetic sample uses the selected model and server timings. No server is started or reconfigured. Up to 128 output tokens; allow up to 3 minutes.") }
        C.SettingsComboBox {
          model: [root.tr("Short input"), root.tr("Medium input"), root.tr("Long input")]
          currentIndex: root.p("model-speed-size", 1)
          enabled: !root.p("model-speed-running", false)
          onSelected: function(index) { root.set("model-speed-size", index) }
        }
        C.SettingsButtonsRow {
          C.SettingsButton { text: root.tr("Measure model speed"); enabled: root.idle; onClicked: root.call("measure-model-speed") }
          C.SettingsButton { visible: root.p("model-speed-running", false); text: root.tr("Cancel"); onClicked: root.call("cancel-model-speed") }
        }
        C.StatusLine { text: root.p("model-speed-status", "") }
        C.SettingsCaption { text: root.p("model-speed-result", ""); color: Commons.Color.foreground }
        C.SettingsCaption { text: root.tr("Last measurement, not a guarantee: input length, cache, GPU load and engine settings change the speed. Missing server timings are shown as unavailable. First-token and total time may include waiting and model loading.") }
      }

      C.SettingsCard {
        C.SettingsCaption { text: root.tr("Existing Strata Linux installation") }
        C.SettingsLineEdit {
          text: root.strataFolder
          placeholderText: root.tr("Folder containing .venv, serve/server.py and strata-<model>.json")
          onTextEdited: root.strataFolder = text
        }
        C.SettingsButtonsRow {
          C.SettingsButton {
            text: root.tr("Use this Strata folder")
            enabled: root.idle && root.strataFolder.trim() !== ""
            onClicked: root.call("strata-folder-selected", [root.strataFolder])
          }
          C.SettingsButton { text: root.tr("Strata folder…"); enabled: root.idle; onClicked: root.call("strata-find-folder-clicked") }
          C.SettingsButton { visible: root.llamaInstalled; text: root.tr(".gguf file…"); enabled: root.idle; onClicked: root.call("choose-custom-gguf-clicked") }
        }
        C.SettingsButtonsRow {
          C.SettingsButton {
            text: root.tr("Connect by address…")
            enabled: root.idle
            onClicked: {
              root.set("local-connect-auto", false)
              root.set("local-connect-open", !root.p("local-connect-open", false))
            }
          }
        }
        C.WrapBlock {
          visible: root.p("strata-update-supported", false)
          C.SettingsCaption { text: root.tr("Installed Strata engine: {}", [root.p("strata-engine-version", "")]) }
          C.SettingsCaption { text: root.tr("Strata release and engine versions differ. Checks use the latest official feed; updates replace only the engine. Model weights are kept. A running server restarts.") }
          C.SettingsButtonsRow {
            C.SettingsButton { text: root.tr("Check engine updates"); enabled: root.idle; onClicked: root.call("strata-engine-check") }
            C.SettingsButton { text: root.tr("Update Strata engine"); enabled: root.idle; onClicked: root.call("strata-engine-update") }
            C.SettingsButton { visible: root.p("strata-update-job", 0) !== 0; text: root.tr("Cancel"); onClicked: root.call("cancel-local-ai-clicked") }
          }
          C.StatusLine { text: root.p("strata-update-status", "") }
        }
        C.WrapBlock {
          visible: root.p("local-connect-open", false)
          C.SettingsLineEdit {
            text: root.p("ai-local-base-url-input", "")
            placeholderText: root.tr("local URL — http://127.0.0.1:11434/v1 (Ollama)")
            onTextEdited: root.set("ai-local-base-url-input", text)
          }
          C.SettingsLineEdit {
            text: root.p("ai-local-bearer-input", "")
            placeholderText: root.tr("local server bearer token (optional)")
            password: true
            onTextEdited: root.set("ai-local-bearer-input", text)
          }
          C.SettingsButton {
            text: root.tr("Clear saved token")
            onClicked: { root.call("ai-local-bearer-save", [""]); root.set("ai-local-bearer-input", "") }
          }
          C.SettingsComboBox {
            model: root.p("ai-local-models", [])
            currentIndex: root.p("ai-local-model-index", 0)
            onSelected: function(index) { root.choose("ai-local-model-index", index, "ai-local-model-selected", model[index]) }
          }
          C.SettingsButton {
            text: root.tr("Connect")
            enabled: root.idle
            onClicked: {
              var token = root.p("ai-local-bearer-input", "")
              if (token !== "") { root.call("ai-local-bearer-save", [token]); root.set("ai-local-bearer-input", "") }
              root.call("ai-local-base-url-save", [root.p("ai-local-base-url-input", "")])
              root.call("ai-local-test-clicked")
            }
          }
        }
        C.SettingsButton { text: root.tr("Inkling 2 Mini model and licence"); onClicked: root.call("strata-license-clicked") }
      }

      C.SettingsCard {
        title: root.tr("What the model can do")
        C.DarkCheck {
          text: root.tr("Local model reasoning/thinking (slower, off = faster)")
          checked: root.p("ai-local-thinking", false)
          onToggled: function(checked) { root.choose("ai-local-thinking", checked, "ai-local-thinking-changed") }
        }
        C.DarkCheck {
          text: root.tr("Searches the knowledge base and personal memory")
          checked: root.p("ai-agent-tools", false)
          onToggled: function(checked) { root.choose("ai-agent-tools", checked, "ai-agent-tools-changed") }
        }
        C.DarkCheck {
          x: Style.space(8)
          width: parent.width - x
          text: root.tr("Also search the web (DuckDuckGo)")
          checked: root.p("ai-web-search", false)
          enabled: root.p("ai-agent-tools", false)
          onToggled: function(checked) { root.choose("ai-web-search", checked, "ai-web-search-changed") }
        }
        C.SettingsCaption { text: root.tr("Fast answers can search the web and read public pages when enabled: at most two lookups with a 15-second lookup budget. The model decides when to look up; web queries go to DuckDuckGo. A server without tool support answers without web lookup.") }
        C.DarkCheck {
          visible: root.p("ai-local-vision-available", true)
          text: root.tr("Local model supports images (vision)")
          checked: root.p("ai-local-vision", false)
          onToggled: function(checked) { root.choose("ai-local-vision", checked, "ai-local-vision-changed") }
        }
        C.WrapBlock {
          visible: root.llamaInstalled && root.managed && !root.p("ai-local-vision-available", true)
          C.StatusLine {
            text: root.tr(root.modelProfile !== 2
              ? "Local images need the installed 12B model and its projector. For the cloud or another server, use the Screenshots (F8) tab."
              : root.p("quality-vision-supported", false)
              ? "Vision for 26B requires its matching ~1.1 GiB projector."
              : "Update the local engine before installing Vision for 26B.")
            tone: "warning"
          }
          C.SettingsButton {
            visible: root.modelProfile === 2 && root.p("quality-vision-supported", false)
            text: root.tr(root.visionDownloading ? "Installing Vision…" : "Install Vision for 26B (~1.1 GiB)")
            enabled: !root.builtinBusy
            onClicked: root.call("download-vision12b-clicked")
          }
        }
        C.LocalModelRow {
          visible: root.visionDownloading
          service: root.service
          title: root.tr("Install Vision for 26B (~1.1 GiB)")
          detail: root.visionStatus
          action: root.tr("Installing Vision…")
          actionEnabled: false
          busy: true
          progressVisible: true
          progress: root.p("quality-progress", 0)
          onCancelClicked: root.call("cancel-local-ai-clicked")
        }
      }

      C.SettingsCard {
        visible: root.llamaInstalled && root.managed
        C.SettingsButton {
          text: root.tr(root.p("local-more-open", false) ? "Hide fine tuning" : "Show fine tuning")
          onClicked: root.set("local-more-open", !root.p("local-more-open", false))
        }
        C.WrapBlock {
          visible: root.p("local-more-open", false)
          C.SettingsSeparator {}
          C.SectionTitle { text: root.tr("Context window") }
          C.SettingsSlider {
            minimum: 0.99
            maximum: root.p("ai-local-context-max-k", 32) >= 96 ? 6.01
              : root.p("ai-local-context-max-k", 32) >= 64 ? 5.01
              : root.p("ai-local-context-max-k", 32) >= 32 ? 4.01
              : root.p("ai-local-context-max-k", 32) >= 16 ? 3.01 : 2.01
            value: root.p("ai-local-context-preview-index", 0) + 1
            enabled: !root.builtinBusy
            onChanged: function(value) { root.call("ai-local-context-preview-changed", [value - 1]) }
          }
          C.SettingsCaption {
            text: root.p("ai-local-context-preview-index", 0) === 0
              ? root.tr("Selected: Auto ({}K)", [root.p("ai-local-context-auto-k", 16)])
              : root.tr("Selected: {}K", [root.p("ai-local-context-preview-index", 0) === 1 ? 8
                : root.p("ai-local-context-preview-index", 0) === 2 ? 16
                : root.p("ai-local-context-preview-index", 0) === 3 ? 32
                : root.p("ai-local-context-preview-index", 0) === 4 ? 64 : 96])
          }
          C.SettingsCaption { text: root.p("ai-local-context-vram-hint", "") }
          C.SettingsButton {
            text: root.tr(root.modelSwitching ? "Applying…" : "Apply context")
            enabled: root.p("ai-local-context-preview-index", 0) !== root.p("ai-local-context-index", 0) && !root.builtinBusy
            onClicked: root.call("ai-local-context-changed", [root.p("ai-local-context-preview-index", 0)])
          }
          C.SettingsSeparator {}
          C.SettingsCaption {
            text: root.p("engine-build", "") !== ""
              ? root.tr("Engine llama.cpp {}. The app checks it weekly and verifies a new build before replacing the current one.", [root.p("engine-build", "")])
              : root.tr("Engine llama.cpp. The app checks it weekly and verifies a new build before replacing the current one.")
            font.pixelSize: Style.font.bodySmall
          }
          C.SettingsButtonsRow {
            C.SettingsButton {
              text: root.tr(root.engineUpdating ? "Updating…" : "Update engine")
              enabled: !root.builtinBusy
              onClicked: root.call("update-engine-clicked")
            }
            C.SettingsButton {
              text: root.tr(root.installing ? "Installing…" : "Install / complete local AI")
              enabled: root.idle
              onClicked: root.call("install-local-ai-clicked")
            }
          }
          C.StatusLine {
            text: root.p("local-ai-gpu", "")
            tone: root.p("local-ai-on-gpu", false) ? "good" : "warning"
          }
        }
      }
    }
  }
}
