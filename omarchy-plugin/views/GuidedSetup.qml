pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons as Commons
import "../tile" as Tile
import "small" as Small

ColumnLayout {
  id: root
  required property var view
  function p(key, fallback) { return view.p(key, fallback) }
  function tr(key, args) { return view.tr(key, args) }
  function call(key, args) { view.call(key, args) }
  readonly property bool subscription: p("p100-mode", false)
  readonly property int phase: p("automatic-phase", 0)
  readonly property int step: p("p100-phase", 0)
  readonly property bool connected: subscription && [6, 7, 8, 9, 11].includes(step)
  readonly property bool subscriptionKnown: connected || step === 10
  property bool editingLink: false
  readonly property bool showLink: editingLink || (!subscriptionKnown && !checking)
  onStepChanged: {
    editingLink = false
    if (view) Qt.callLater(view.showPage)
  }
  onSubscriptionChanged: {
    editingLink = false
    if (view) Qt.callLater(view.showPage)
  }
  onPhaseChanged: if (view) Qt.callLater(view.showPage)
  readonly property bool busy: p("setup-busy", false)
  readonly property bool checking: p("p100-busy", false)
  readonly property bool speechBusy: p("p100-speech-busy", false)
  readonly property bool voiceBusy: p("subscription-voice-busy", false)
  readonly property int minutes: p("strata-tune-minutes", 0)
  Layout.fillWidth: true
  spacing: Commons.Style.spacing.md
  component Note: Tile.Label {
    Layout.fillWidth: true
    Layout.minimumWidth: 0
    wrapMode: Text.Wrap
    visible: text !== ""
  }

  Note {
    text: root.tr(root.connected ? "Subscription connected" : root.step === 10 ? "Ninitux subscription" : root.subscription ? "Set up with my subscription" : "Set up this computer")
    font.pixelSize: Commons.Style.font.heading
    font.bold: true
  }
  ColumnLayout {
    Layout.fillWidth: true
    visible: !root.subscription
    ColumnLayout {
      Layout.fillWidth: true
      visible: root.phase === 0
      enabled: !root.busy
      Small.Action {
        visible: root.p("p100-available", false)
        text: root.tr("Set up with my subscription") + " · Ninitux AI"
        onClicked: root.call("p100-open")
      }
      Note { text: root.tr("Prepare the model, speech recognition and sound for a call.") }
      Note { id: goalLabel; text: root.tr("What should Suflyor set up? For example, short answers (optional)") }
      Small.Input {
        id: goal
        Layout.fillWidth: true
        Accessible.name: goalLabel.text
      }
      Note { id: queryLabel; text: root.tr("Model name or Hugging Face link") }
      Small.Input {
        id: query
        Layout.fillWidth: true
        Accessible.name: queryLabel.text
        text: root.p("online-model-input", "")
        onTextEdited: root.view.set("online-model-input", text)
      }
      Note { id: identityLabel; text: root.tr("Ninitux subscription link (if needed)") }
      Small.Input {
        id: identity
        Layout.fillWidth: true
        password: true
        Accessible.name: identityLabel.text
      }
      Small.Action {
        text: root.tr("Set up for me")
        onClicked: {
          root.call("automatic-start", [goal.text, identity.text, query.text])
          identity.clear()
        }
      }
      Small.Action { text: root.tr("Connect a model server"); onClicked: root.call("open-model-server") }
      Small.Action { text: root.tr("Choose providers manually"); onClicked: root.call("manual-mode-chosen") }
    }
    Note { text: root.p("setup-detail", "") }
    Small.Action { visible: root.phase === 2; text: root.tr("Install and test"); onClicked: root.call("automatic-continue") }
    Small.Action {
      visible: root.phase === 3
      text: root.tr("Record the verification phrase")
      onClicked: { root.view.set("automatic-tune", false); root.call("automatic-continue") }
    }
    Small.Action {
      visible: root.phase === 3 && root.minutes > 0
      text: root.tr("Record the phrase and tune Strata (about {} min)", [root.minutes])
      onClicked: { root.view.set("automatic-tune", true); root.call("automatic-continue") }
    }
    Small.Action { visible: root.phase === 4; text: root.tr("Start working"); onClicked: root.call("finished") }
    Small.Action { visible: root.phase === 5; text: root.tr("Connect a model server"); onClicked: root.call("open-model-server") }
    Small.Action {
      visible: root.busy || [2, 3, 5].includes(root.phase)
      text: root.tr(root.busy ? "Cancel" : "Choose another model")
      onClicked: root.call("automatic-stop")
    }
  }
  ColumnLayout {
    visible: root.subscription
    Layout.fillWidth: true
    Small.Action {
      visible: root.subscriptionKnown && !root.speechBusy && !root.voiceBusy && !root.checking
      text: root.tr(root.editingLink ? "Keep current link" : "Change subscription link")
      onClicked: {
        root.view.set("p100-link", "")
        root.editingLink = !root.editingLink
      }
    }
    Note { visible: root.showLink; text: root.tr("Suflyor looks for VPNRouter on this PC. If no subscription is found, paste your personal link once. The public Boosty page is not a sign-in link.") }
    Note { id: linkLabel; visible: root.showLink; text: root.tr("Ninitux subscription link") }
    Small.Input {
      Layout.fillWidth: true
      visible: root.showLink
      text: root.p("p100-link", "")
      password: true
      enabled: !root.checking
      Accessible.name: linkLabel.text
      onAccepted: root.call("p100-check")
      onTextEdited: {
        root.view.set("p100-link", text)
        if (!root.editingLink) root.call("p100-link-edited", [text])
      }
    }
    Note { text: root.p("p100-detail", "") }
    Note { text: root.p("p100-model", "") ? root.tr("Ninitux AI model: {}", [root.p("p100-model", "")]) : "" }
    Note { text: root.p("p100-speech-detail", "") }
    Note { text: root.p("p100-probe-answer", "") }
    Small.Action { visible: !root.checking; text: root.tr(root.step === 10 && !root.editingLink ? "Use Ninitux AI for answers" : "Check again"); onClicked: root.call(root.step === 10 && !root.editingLink ? "p100-confirm-model" : "p100-check") }
    Small.Action { visible: root.p("p100-can-request", false); text: root.tr(root.p("p100-request-again", false) ? "Request again" : "Request access in Telegram"); onClicked: root.call("p100-request") }
    Small.Action { visible: root.p("p100-can-open-telegram", false); text: root.tr("Open Telegram"); onClicked: root.call("p100-open-telegram") }
    Small.Action { visible: root.p("p100-can-record", false); text: root.tr("Record the verification phrase"); onClicked: root.call("p100-record") }
    Small.Action { visible: root.checking || root.p("p100-waiting", false) || root.speechBusy || root.voiceBusy; text: root.tr("Cancel"); onClicked: root.call("p100-cancel") }
    Note { text: root.p("subscription-answer-names", []).length ? root.tr("Subscription answers handle text only. The screenshot model stays unchanged.") : "" }
    Repeater {
      model: root.p("subscription-answer-names", [])
      delegate: Small.Action {
        required property int index
        required property string modelData
        text: root.tr("Use {} for answers", [modelData])
        enabled: !root.checking && !root.speechBusy
        onClicked: root.call("subscription-choice", [false, index])
      }
    }
    Note { text: root.p("subscription-voice-names", []).length ? root.tr("Connecting a voice sends only a test sentence to the named processor. Nothing is played.") : "" }
    Repeater {
      model: root.p("subscription-voice-names", [])
      delegate: Small.Action {
        required property int index
        required property string modelData
        text: root.tr("Connect voice: {}", [modelData])
        enabled: !root.checking && !root.speechBusy && !root.voiceBusy
        onClicked: root.call("subscription-choice", [true, index])
      }
    }
    Note { text: root.p("subscription-voice-status", "") }
    Small.Action {
      visible: root.step === 6 && root.p("p100-text-only-option", false)
      enabled: !root.checking && !root.voiceBusy
      text: root.tr("Start working")
      onClicked: root.call("p100-text-only")
    }
    Note { id: questionLabel; visible: root.step === 8; text: root.tr("Ask Ninitux AI a question (optional)") }
    Small.Input {
      id: question
      visible: root.step === 8
      Layout.fillWidth: true
      Accessible.name: questionLabel.text
      enabled: !root.p("p100-ask-busy", false)
      onAccepted: if (text.trim()) root.call("p100-ask", [text])
    }
    Small.Action { visible: root.step === 8; text: root.tr(question.enabled ? "Ask Ninitux AI" : "Ninitux AI is answering…"); enabled: question.enabled && question.text.trim() !== ""; onClicked: root.call("p100-ask", [question.text]) }
    Note { text: root.p("p100-answer", "") }
    Small.Action { visible: [8, 9, 11].includes(root.step); text: root.tr("Start working"); onClicked: root.call("finished") }
    Small.Action { text: root.tr("Use my own speech recognition"); enabled: !root.checking; onClicked: root.view.openSettings(12) }
    Small.Action { visible: root.showLink && !root.subscriptionKnown; text: root.tr("Get a subscription on Boosty"); onClicked: root.call("p100-open-boosty") }
    Small.Action { text: root.tr("Choose another setup"); enabled: !root.checking; onClicked: { question.clear(); root.call("p100-back") } }
  }
}
