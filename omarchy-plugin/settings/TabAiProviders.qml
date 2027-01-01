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
  readonly property bool measuring: p("model-speed-running", false)
  readonly property bool strataUpdating: p("strata-update-job", 0) !== 0
  readonly property bool builtinBusy: installing || qualityDownloading || modelSwitching || visionDownloading || engineUpdating || measuring
  readonly property bool strataBusy: p("strata-busy", false)
  readonly property bool idle: !builtinBusy && !strataBusy
  readonly property var catalogueRows: p("catalogue-rows", [])
  readonly property string query: p("model-search", "")
  // See SettingsWindow.model-source-page. The choice screen is also the
  // empty state, so a first-time user doesn't need to press Change first.
  readonly property int page: p("model-source-page", 5)
  readonly property bool advanced: p("model-advanced-open", false)
  readonly property int cloudService: p("cloud-service-index", 0)
  readonly property bool subscriptionCard: !advanced && page === 2 && cloudService >= 4
  readonly property bool canOpenSubscription: idle && !p("server-busy", false)
  readonly property bool searching: p("found-models-searching", false)
  readonly property int unavailableCount: p("unavailable-model-count", 0)
  readonly property bool confirmCleanup: p("basalt-quarantine-pending", false)
  readonly property bool picker: !advanced && (page === 6 || (page === 5 && nowState === 4))
  readonly property bool hasChoices: picker && catalogueRows.length > 0 && catalogueRows[catalogueRows.length - 1].job === 0
  readonly property bool showList: !advanced && (page === 0 || page === 3 || page === 4 || page === 7 || hasChoices)
  readonly property int parentPage: page === 7 ? 0 : page === 1 ? 4 : page === 6 || nowState === 4 ? 5 : 6
  readonly property bool hasJob: catalogueRows.length > 0 && catalogueRows[0].job !== 0
  readonly property bool canCheck: provider === 1 || provider === 5
  readonly property int nowState: p("now-state", 4)
  function browse(next) {
    if (advanced) set("model-advanced-open", false)
    if (page !== next) call("model-source-browse", [next])
  }
  function clearTest() {
    set("ai-bridge-test-result", "")
    set("direct-apply-status", "")
  }
  function editDraft(providerName, key, value) {
    set(providerName + "-" + key, value)
    set(providerName + "-draft-dirty", true)
    clearTest()
  }

  // Mirror the Slint changed handlers. RemoteWindow.rev also changes for output
  // rows and progress ticks, so compare only the inputs that affect the list.
  readonly property string catalogueInputs: JSON.stringify([
    query, page, picker, p("show-unavailable-models", false), provider, modelProfile,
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
    root.call("open-subscription-wizard")
  }
  function choose(name, value, callback, argument) {
    root.set(name, value)
    root.call(callback, [argument === undefined ? value : argument])
  }
  onWinChanged: Qt.callLater(root.refreshCatalogue)

  // Keep cloud settings in the host's draft until the user chooses Apply.
  component ApiDraft: C.WrapBlock {
    id: draft
    required property string api
    readonly property bool openAi: api === "openai"
    C.SettingsCaption { text: root.tr("API key:") + " " + root.p(draft.api + "-key-status", "") }
    C.SettingsLineEdit {
      text: root.p(draft.api + "-key-input", "")
      password: true
      placeholderText: root.tr(draft.openAi ? "paste OpenAI API key" : "paste Anthropic API key")
      onTextEdited: root.editDraft(draft.api, "key-input", text)
    }
    C.SettingsLineEdit {
      text: root.p(draft.api + "-base-url-input", "")
      placeholderText: draft.openAi ? "https://api.openai.com/v1" : "https://api.anthropic.com/v1"
      onTextEdited: root.editDraft(draft.api, "base-url-input", text)
    }
    C.SettingsLineEdit {
      text: root.p(draft.api + "-model-input", "")
      placeholderText: root.tr(draft.openAi ? "OpenAI model ID" : "Anthropic model ID")
      onTextEdited: root.editDraft(draft.api, "model-input", text)
    }
    C.DarkCheck {
      text: root.tr("Use for screenshots ({})", [root.p("shortcut-labels", [])[4]])
      checked: root.p(draft.api + "-use-for-vision", false)
      onToggled: function(checked) { root.editDraft(draft.api, "use-for-vision", checked) }
    }
    C.SettingsButtonsRow {
      C.SettingsButton {
        text: root.tr(draft.openAi ? "Test OpenAI connection" : "Test Anthropic connection")
        onClicked: root.call("ai-bridge-test-clicked")
      }
      C.SettingsButton {
        text: root.tr("Apply")
        enabled: root.idle && (!root.p(draft.api + "-provider-active", false) || root.p(draft.api + "-draft-dirty", false))
        onClicked: root.call(draft.api + "-apply-clicked")
      }
    }
    C.StatusLine { text: root.p("ai-bridge-test-result", ""); tone: "accent" }
    C.StatusLine { text: root.p("direct-apply-status", "") }
  }

  component Reasoning: C.WrapBlock {
    id: reasoning
    required property string propertyName
    required property string callbackName
    C.SettingsCaption { text: root.tr("Reasoning effort:"); font.pixelSize: Style.font.bodySmall }
    C.SettingsComboBox {
      accessibleName: root.tr("Reasoning effort:")
      model: [root.tr("Model default"), root.tr("Off — answer at once"), root.tr("Minimal"), root.tr("Low"), root.tr("Medium"), root.tr("High")]
      currentIndex: root.p(reasoning.propertyName, 0)
      onSelected: function(index) { root.choose(reasoning.propertyName, index, reasoning.callbackName) }
    }
    C.SettingsCaption {
      text: root.tr("Sent with every request. «Off — answer at once» makes thinking models such as Gemini answer without reasoning first; a server that does not know the setting may reject requests — choose «Model default» then.")
    }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    visible: !root.advanced && root.page === 5 && root.nowState !== 4
    title: root.tr("Model for answers")
    C.SettingsFieldRow {
      Column {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: Style.space(4)
        C.SettingsCaption { text: root.p("now-title", ""); color: Commons.Color.foreground; font.pixelSize: Style.font.body; font.bold: true }
        C.SettingsCaption { text: root.p("now-detail", ""); visible: text !== "" }
        C.SettingsCaption {
          text: root.tr(root.nowState === 1 ? "Working" : root.nowState === 2 ? "Starting/Loading" : root.nowState === 3 ? "Not answering" : root.nowState === 4 ? "Not set up" : root.nowState === 5 ? "Configured" : root.nowState === 6 ? "Busy" : "Checking…")
          color: root.nowState === 1 ? Commons.Color.accent : root.nowState === 3 || root.nowState === 6 ? Commons.Color.urgent : Commons.Color.foreground
        }
      }
      C.SettingsButton {
        compact: true
        visible: root.canCheck
        text: root.tr("Check connection")
        enabled: root.idle
        onClicked: root.call("ai-local-test-clicked")
      }
    }
    C.StatusLine { visible: root.canCheck && text !== ""; text: root.p("ai-local-test-result", "") }
    C.SettingsButtonsRow {
      C.SettingsButton { text: root.tr("Change model"); selected: true; onClicked: root.browse(6) }
      C.SettingsButton { text: root.tr("Advanced"); onClicked: root.set("model-advanced-open", true) }
    }
  }

  C.SettingsButtonsRow {
    width: Math.max(0, root.width - root.padding * 2)
    visible: root.advanced || (root.page !== 5 && !(root.page === 6 && root.nowState === 4))
    C.SettingsButton {
      text: root.tr(root.advanced ? "Back to models" : root.page === 1 ? "Back to servers" : root.page === 7 ? "Back to files" : "Back")
      onClicked: {
        if (root.advanced) root.set("model-advanced-open", false)
        else root.browse(root.parentPage)
      }
    }
  }
  C.WrapBlock {
    width: Math.max(0, root.width - root.padding * 2)
    visible: implicitHeight > 0
    C.StatusLine { text: root.p("now-notice", ""); tone: "warning" }
    C.StatusLine { text: root.p("local-choice-status", ""); tone: "accent" }
    C.SettingsFieldRow {
      // Jobs must remain cancellable after leaving their settings.
      visible: root.engineUpdating || (!root.advanced && (root.measuring || root.strataUpdating))
      C.StatusLine {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        text: root.p(root.measuring ? "model-speed-status" : root.strataUpdating ? "strata-update-status" : "engine-update-status", "")
      }
      C.SettingsButton {
        compact: true
        text: root.tr("Cancel")
        onClicked: root.call(root.measuring ? "cancel-model-speed" : "cancel-local-ai-clicked")
      }
    }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    visible: root.showList || root.hasJob
    C.WrapBlock {
      visible: root.showList
      C.SettingsFieldRow {
        C.SettingsCaption {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          font.bold: true
          text: root.tr(root.hasChoices ? "Installed models" : root.page === 7 ? "Open a GGUF file"
            : root.page === 3 ? "Available to download" : root.page === 4 ? "Servers" : "Models on this PC")
        }
        C.SettingsButton {
          compact: true
          visible: root.page === 4
          text: root.tr("Connect by address…")
          enabled: root.idle && !root.p("server-busy", false)
          onClicked: root.browse(1)
        }
        C.SettingsButton {
          compact: true
          visible: root.page === 0 || root.page === 4
          text: root.tr(root.searching ? "Cancel" : "Refresh")
          onClicked: root.call(root.searching ? "found-models-cancel" : "catalogue-refresh")
        }
        C.SettingsButton {
          compact: true
          visible: root.page === 3
          text: root.tr("Set up this computer")
          enabled: root.idle
          onClicked: root.call("open-wizard-clicked")
        }
      }
      C.SettingsCaption {
        visible: root.page === 7
        text: root.tr(root.llamaInstalled ? "The engine is installed. Go back and choose a file."
          : "The built-in engine comes with Gemma. After installation, choose your file. Your current model will stay selected.")
      }
      C.SettingsButton {
        visible: root.page === 0
        text: root.tr("Use a GGUF file…")
        enabled: root.idle
        onClicked: root.llamaInstalled ? root.call("choose-custom-gguf-clicked") : root.browse(7)
      }
      C.SettingsFieldRow {
        visible: !root.picker && root.page !== 7 && (root.catalogueRows.length + root.unavailableCount > 4 || root.query !== "")
        C.SettingsLineEdit {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          placeholderText: root.tr("Search models…")
          text: root.query
          onTextEdited: root.set("model-search", text)
        }
        C.SettingsButton {
          visible: root.query !== ""
          compact: true
          text: root.tr("Clear")
          onClicked: root.set("model-search", "")
        }
      }
      C.SettingsButton {
        visible: root.page === 3 && root.p("hub-search-available", false)
        text: root.tr("Find a specific local model")
        enabled: root.idle
        onClicked: root.call("open-model-search", [root.query])
      }
      C.StatusLine { text: root.p("catalogue-note", ""); tone: "muted" }
      C.SettingsFieldRow {
        visible: root.page === 3 && root.p("basalt-quarantine-size", "") !== ""
        C.SettingsCaption {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          text: root.tr("Rejected Basalt downloads take {}.", [root.p("basalt-quarantine-size", "")])
          color: Commons.Color.urgent
        }
        C.SettingsButton {
          compact: true
          visible: !root.confirmCleanup
          text: root.tr("Delete rejected downloads")
          enabled: root.idle
          onClicked: root.call("basalt-quarantine-clear")
        }
      }
      C.WrapBlock {
        visible: root.confirmCleanup
        C.SettingsCaption {
          text: root.tr("Permanently delete rejected Basalt downloads? Installed models will stay.")
          color: Commons.Color.urgent
        }
        C.SettingsButtonsRow {
          C.SettingsDangerButton {
            text: root.tr("Delete permanently")
            enabled: root.idle
            onClicked: root.call("basalt-quarantine-confirm", [true])
          }
          C.SettingsButton {
            text: root.tr("Cancel")
            onClicked: root.call("basalt-quarantine-confirm", [false])
          }
        }
      }
      C.SettingsCaption { visible: (root.page === 0 || root.page === 4) && root.searching; text: root.tr("Searching…") }
      C.SettingsCaption {
        visible: root.page !== 7 && !root.searching && root.catalogueRows.length === 0
        text: root.tr(root.query !== "" ? "No models match this filter."
          : root.page === 4 ? "No model servers found."
          : root.page === 3 ? "No downloads available for this computer."
          : "No local answer models found. Choose a server or download a model.")
      }
    }
    C.WrapBlock {
      // The daemon maps indices to actions. Never re-sort or filter rows here.
      Repeater {
        model: root.showList || root.hasJob ? root.catalogueRows : []
        delegate: C.WrapBlock {
          id: entry
          required property var modelData
          required property int index
          readonly property int job: modelData.job
          visible: root.showList || job !== 0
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
        visible: root.showList && root.page === 4
        text: root.tr("Show connection templates")
        checked: root.p("show-unavailable-models", false)
        onToggled: function(checked) { root.set("show-unavailable-models", checked) }
      }
      C.DarkCheck {
        visible: root.showList && root.page === 3 && root.unavailableCount > 0 && root.query === ""
        text: root.tr("Show unchecked or unavailable models ({})", [root.unavailableCount])
        checked: root.p("show-unavailable-models", false)
        onToggled: function(checked) { root.set("show-unavailable-models", checked) }
      }
    }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    visible: root.picker
    title: root.tr(root.hasChoices ? "More options" : "Choose a model for answers")
    C.SettingsButtonsRow {
      columns: width < Style.space(318) ? 1 : 2
      C.SettingsButton { text: root.tr("On this PC"); onClicked: root.browse(0) }
      C.SettingsButton { text: root.tr("Download models"); onClicked: root.browse(3) }
      C.SettingsButton { text: root.tr("Servers"); onClicked: root.browse(4) }
      C.SettingsButton { text: root.tr("Cloud services"); onClicked: root.browse(2) }
    }
    C.SettingsButton {
      text: root.tr(root.provider === 5 ? "Manage Ninitux AI" : "Connect Ninitux AI")
      enabled: root.canOpenSubscription
      onClicked: root.openP100()
    }
    C.SettingsButton {
      visible: root.nowState === 4
      text: root.tr("Advanced")
      onClicked: root.set("model-advanced-open", true)
    }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    visible: !root.advanced && root.page === 2
    title: root.tr("Cloud service")
    C.SettingsComboBox {
      accessibleName: root.tr("Cloud service")
      model: [root.tr("OpenAI-compatible bridge"), root.tr("OpenAI API (Responses)"), root.tr("Anthropic API (Messages)"), root.tr("ChatGPT via Codex (experimental)"), root.tr("Ninitux AI"), root.tr("Ninitux subscription")]
      currentIndex: root.cloudService
      onSelected: function(index) {
        root.set("cloud-service-index", index)
        root.clearTest()
        root.call("server-edited", [true])
        if (index === 3) root.call("codex-models-refresh")
      }
    }
    C.SettingsCaption {
      visible: root.cloudService >= 4
      text: root.tr(root.cloudService === 4 ? "View subscription models or change your link. Saved links are checked automatically." : "The setup wizard connects text answers through your Ninitux subscription. Set up screenshots separately.")
    }
    C.SettingsButton {
      visible: root.subscriptionCard
      enabled: root.canOpenSubscription
      text: root.tr("Manage Ninitux AI")
      onClicked: root.openP100()
    }
    ApiDraft { visible: root.cloudService === 1; api: "openai" }
    ApiDraft { visible: root.cloudService === 2; api: "anthropic" }
  }
  ServerConnection {
    width: Math.max(0, root.width - root.padding * 2)
    view: root
    visible: !root.advanced && showForm
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    visible: root.advanced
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
      text: root.tr("For existing Strata weights, select the parent folder of Strata-data.")
    }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    visible: (root.advanced && (root.provider === 0 || root.provider === 1 || root.provider === 2 || root.provider === 3))
      || (!root.advanced && root.page === 2 && root.cloudService === 3)
    C.WrapBlock {
      visible: root.advanced && root.provider === 0
      C.SectionTitle { text: root.tr("Cloud bridge") }
      Reasoning { propertyName: "ai-reasoning-index"; callbackName: "ai-reasoning-changed" }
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
      visible: root.advanced && root.provider === 2
      Reasoning { propertyName: "openai-reasoning-index"; callbackName: "openai-reasoning-changed" }
    }

    C.WrapBlock {
      visible: root.advanced && root.provider === 3
      C.DarkCheck {
        text: root.tr("Prompt caching")
        checked: root.p("ai-prompt-cache", false)
        onToggled: function(checked) { root.choose("ai-prompt-cache", checked, "ai-prompt-cache-changed") }
      }
    }

    C.WrapBlock {
      visible: !root.advanced && root.page === 2 && root.cloudService === 3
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
          accessibleName: root.tr("Account model:")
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
        accessibleName: root.tr("Reasoning effort:")
        model: root.p("codex-reasoning-labels", [])
        currentIndex: root.p("codex-reasoning-index", 0)
        enabled: !root.codexBusy && model.length > 0
        onSelected: function(index) { root.choose("codex-reasoning-index", index, "codex-reasoning-selected") }
      }
      C.DarkCheck {
        text: root.tr("Use this model for screenshots ({})", [root.p("shortcut-labels", [])[4]])
        checked: root.p("codex-use-for-vision", false)
        enabled: root.p("codex-catalog-verified", false) && root.p("codex-model-accepts-images", false) && !root.codexBusy
        onToggled: function(checked) { root.editDraft("codex", "use-for-vision", checked) }
      }
      C.SettingsButton {
        text: root.tr("Apply")
        enabled: !root.codexBusy && root.p("codex-catalog-verified", false) && root.p("codex-model-index", -1) >= 0 && (root.provider !== 4 || root.p("codex-draft-dirty", false))
        onClicked: root.call("codex-apply-clicked")
      }
      C.StatusLine { text: root.p("direct-apply-status", "") }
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
      visible: root.advanced && root.provider === 1
      C.SettingsCard {
        title: root.tr("Model speed")
        C.SettingsCaption { text: root.tr("Prefill reads the input; decode generates the answer. A synthetic sample uses the selected model and server timings. No server is started or reconfigured. Up to 128 output tokens; allow up to 3 minutes.") }
        C.SettingsComboBox {
          accessibleName: root.tr("Test input length")
          model: [root.tr("Short input"), root.tr("Medium input"), root.tr("Long input")]
          currentIndex: root.p("model-speed-size", 1)
          enabled: !root.p("model-speed-running", false)
          onSelected: function(index) { root.set("model-speed-size", index) }
        }
        C.SettingsButtonsRow {
          C.SettingsButton { text: root.tr("Measure model speed"); enabled: root.idle; onClicked: root.call("measure-model-speed") }
          C.SettingsButton { visible: root.measuring; text: root.tr("Cancel"); onClicked: root.call("cancel-model-speed") }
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
        C.WrapBlock {
          visible: root.p("strata-update-supported", false)
          C.SettingsCaption { text: root.tr("Installed Strata engine: {}", [root.p("strata-engine-version", "")]) }
          C.SettingsCaption { text: root.tr("Strata release and engine versions differ. Checks use the latest official feed; updates replace only the engine. Model weights are kept. A running server restarts.") }
          C.SettingsButtonsRow {
            C.SettingsButton { text: root.tr("Check engine updates"); enabled: root.idle; onClicked: root.call("strata-engine-check") }
            C.SettingsButton { text: root.tr("Update Strata engine"); enabled: root.idle; onClicked: root.call("strata-engine-update") }
            C.SettingsButton { visible: root.strataUpdating; text: root.tr("Cancel"); onClicked: root.call("cancel-local-ai-clicked") }
          }
          C.StatusLine { text: root.p("strata-update-status", "") }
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
              ? "Local images need the installed 12B model and its projector. To use the cloud or another server, open Screenshots."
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
