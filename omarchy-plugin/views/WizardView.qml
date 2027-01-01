pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons as Commons
import "../tile" as Tile
import "small" as Small

Item {
  id: root
  property var win
  readonly property bool manualMode: p("manual-mode", false)
  property var service
  function p(name, fallback) { return win ? win.prop(name, fallback) : fallback }
  function set(name, value) { if (win && service) service.client.set(win.winId, name, value) }
  function call(name, args) { if (win && service) service.client.call(win.winId, name, args || []) }
  function tr(text, args) { return service ? service.tr(text, args || []) : "" }
  function openSettings(tab) {
    if (!root.win || !root.service) return
    // The host dismisses the wizard, opens Settings on this tab and keeps both
    // frontends on one path.
    root.call("open-setup-settings", [tab])
  }
  Accessible.name: root.tr("Setup wizard")
  readonly property bool guided: step === 0 && (p("p100-mode", false) || (!manualMode && p("automatic-available", false)))
  readonly property int step: p("step", 0)
  function revealStep() {
    const flick = railViewport.contentItem as Flickable
    const row = steps.itemAt(root.step)
    if (!row || !flick || !railViewport.visible || flick.height <= 0) return
    if (row.y < flick.contentY) flick.contentY = Math.max(0, row.y)
    else if (row.y + row.height > flick.contentY + flick.height)
      flick.contentY = Math.max(0, row.y + row.height - flick.height)
  }
  function showPage() {
    const card = cardViewport.contentItem as Flickable
    if (card) card.contentY = 0
    root.revealStep()
  }
  onStepChanged: Qt.callLater(root.showPage)
  onGuidedChanged: Qt.callLater(root.showPage)
  onManualModeChanged: Qt.callLater(root.showPage)
  readonly property var checks: [
    { step: 1, title: tr("AI"), level: p("ai-level", 3), detail: p("ai-detail", ""),
      summary: p("summary-ai", ""), button: tr("Test AI"), callback: "ai-test-clicked",
      description: tr("Test your model connection, or return to model setup.") },
    { step: 2, title: tr("Speech recognition (STT)"), level: p("stt-level", 3), detail: p("stt-detail", ""),
      summary: p("summary-stt", ""), button: tr("Test STT"), callback: "stt-test-clicked",
      description: tr("Test speech recognition or choose a speech model for your call.") },
    { step: 3, title: tr("Microphone"), level: p("mic-level", 3), detail: p("mic-detail", ""),
      summary: p("summary-mic", ""), button: tr("Record test"), callback: "mic-test-clicked",
      description: tr("Records 3 seconds. Speak during the test to see your level.") },
    { step: 4, title: tr("System audio"), level: p("sys-level", 3), detail: p("sys-detail", ""),
      summary: p("summary-sys", ""), button: tr("Check system audio"), callback: "sys-test-clicked",
      description: tr("Needed to hear the other side. Plays a short sound and checks that it is recorded.") }
  ]
  // The switch carries intent. Only the shell knows if Hyprland applied it.
  readonly property bool protectionMissing: p("stealth-on", false)
    && !(service && service.stealthRequested === true && service.stealthRuleApplied === true)
  readonly property bool verified: !protectionMissing && checks.every(function(check) { return check.level === 0 })
  readonly property bool needsAttention: protectionMissing || checks.some(function(check) { return check.level === 4 })
  function levelText(level) {
    if (level === -1) return tr("Checking…")
    if (level === 0) return tr("OK")
    if (level === 2) return tr("Not set up")
    if (level === 4) return tr("Needs attention")
    return tr("Not verified")
  }
  function levelColor(level) {
    return level === 0 ? Commons.Color.accent : level === 4 ? Commons.Color.urgent : Commons.Color.foreground
  }
  readonly property var rail: [
    { label: tr("Mode"), level: 0 },
    { label: tr("AI"), level: p("ai-level", 3) },
    { label: tr("STT"), level: p("stt-level", 3) },
    { label: tr("Microphone"), level: p("mic-level", 3) },
    { label: tr("System audio"), level: p("sys-level", 3) },
    { label: tr("Stealth"), level: protectionMissing ? 4 : 0 },
    { label: tr("Done"), level: 3 }
  ]
  // drag-start-requested / drag-moved are native-window chrome, owned by AuxLayer.
  Small.Surface {
    anchors.fill: parent
    view: root
    closeCallback: "cancelled"
    title: root.tr("Setup wizard")
    note: root.guided ? "" : root.tr("Step {} of 7", [root.step + 1])
    RowLayout {
      anchors.fill: parent
      spacing: Commons.Style.spacing.lg
      Controls.ScrollView {
        id: railViewport
        clip: true
        onHeightChanged: Qt.callLater(root.revealStep)
        visible: !root.guided
        Layout.preferredWidth: Commons.Style.space(164)
        Layout.fillHeight: true
        contentWidth: availableWidth
        Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff
        ColumnLayout {
          width: Math.max(0, railViewport.availableWidth - Commons.Style.spacing.sm)
          spacing: Commons.Style.spacing.xs
          Tile.Label {
            text: root.tr("Setup")
            color: Commons.Util.alpha(Commons.Color.foreground, 0.85)
            font.pixelSize: Commons.Style.font.caption
            font.bold: true
          }
          Repeater {
            id: steps
            model: root.rail.length
            onCountChanged: Qt.callLater(root.revealStep)
            delegate: Rectangle {
              id: railStep
              readonly property var modelData: root.rail[index]
              required property int index
              readonly property bool current: root.step === index
              readonly property bool done: index < 6 && root.step > index
              readonly property bool passed: done && modelData.level === 0
              readonly property bool attention: done && modelData.level === 4
              Layout.fillWidth: true
              implicitHeight: Math.max(Commons.Style.space(32), label.implicitHeight + Commons.Style.spacing.sm * 2)
              radius: Commons.Style.cornerRadius
              color: current ? Commons.Style.selectedAccentFill : "transparent"
              Behavior on color {
                ColorAnimation { duration: typeof Commons.Style.duration === "function" ? Commons.Style.duration(120) : 120 }
              }
              Rectangle {
                visible: railStep.current
                width: Commons.Style.space(3)
                height: Math.max(0, parent.height - Commons.Style.spacing.sm * 2)
                y: Commons.Style.spacing.sm
                color: Commons.Color.accent
              }
              RowLayout {
                anchors.fill: parent
                anchors.margins: Commons.Style.spacing.sm
                spacing: Commons.Style.spacing.sm
                Tile.Label {
                  Layout.preferredWidth: Commons.Style.space(22)
                  horizontalAlignment: Text.AlignHCenter
                  text: railStep.passed ? "\uf00c" : railStep.attention ? "\uf12a" : root.tr("{}", [railStep.index + 1])
                  color: railStep.attention ? Commons.Color.urgent : railStep.passed || railStep.current ? Commons.Color.accent : Commons.Util.alpha(Commons.Color.foreground, 0.85)
                  font.bold: true
                }
                Tile.Label {
                  id: label
                  Layout.fillWidth: true
                  Layout.minimumWidth: 0
                  text: railStep.modelData.label
                  color: railStep.current ? Commons.Color.accent : railStep.done ? Commons.Color.foreground : Commons.Util.alpha(Commons.Color.foreground, 0.85)
                }
              }
            }
          }
          Small.Action {
            Layout.fillWidth: true
            text: root.tr("Reading aloud")
            enabled: !root.p("setup-busy", false) && !root.p("p100-busy", false) && !root.p("subscription-voice-busy", false)
            onClicked: root.openSettings(5)
          }
        }
      }
      Rectangle { visible: !root.guided; Layout.fillHeight: true; Layout.preferredWidth: Commons.Style.space(1); color: Commons.Style.normalBorderColor }
      ColumnLayout {
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumWidth: 0
        spacing: Commons.Style.spacing.lg
        Rectangle {
          Layout.fillWidth: true
          Layout.fillHeight: true
          Layout.minimumHeight: 0
          color: Commons.Style.normalFill
          border.color: Commons.Style.normalBorderColor
          radius: Commons.Style.cornerRadius
          Controls.ScrollView {
            id: cardViewport
            clip: true
            anchors.fill: parent
            anchors.margins: Commons.Style.spacing.lg
            contentWidth: availableWidth
            Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff
            ColumnLayout {
              id: cardPages
              width: Math.max(0, cardViewport.availableWidth - Commons.Style.spacing.lg)
              spacing: Commons.Style.spacing.lg
              GuidedSetup { view: root; visible: root.guided }
              ColumnLayout {
                visible: root.step === 0 && !root.manualMode && !root.guided
                Layout.fillWidth: true
                Tile.Label { text: root.tr("Set up this computer"); font.pixelSize: Commons.Style.font.heading; font.bold: true }
                Tile.Label { Layout.fillWidth: true; text: root.tr("Find a local model for fast answers during your calls. A Ninitux subscription lets the setup assistant choose a profile for this computer.") }
                Tile.Label {
                  id: subscriptionLabel
                  Layout.fillWidth: true
                  text: root.tr("Ninitux subscription link (if needed)")
                }
                Small.Input {
                  id: subscription
                  Layout.fillWidth: true
                  password: true
                  enabled: !root.p("setup-busy", false)
                  Accessible.name: subscriptionLabel.text
                }
                Tile.Label { Layout.fillWidth: true; visible: text !== ""; text: root.p("setup-detail", "") }
                Small.Action { text: root.tr("Check this computer"); enabled: !root.p("setup-busy", false); onClicked: { root.call("suggest-setup", [subscription.text]); subscription.clear() } }
                Small.Action { text: root.tr("Apply and test model"); visible: root.p("setup-action", 0) > 0 && root.p("setup-action", 0) < 4; enabled: !root.p("setup-busy", false); onClicked: root.call("apply-setup") }
                Small.Action { text: root.tr("Connect a model server"); visible: root.p("setup-action", 0) === 4; enabled: !root.p("setup-busy", false); onClicked: root.openSettings(11) }
                Small.Action { text: root.tr("Choose providers manually"); enabled: !root.p("setup-busy", false); onClicked: root.call("manual-mode-chosen") }
              }
              ColumnLayout {
                visible: root.step === 0 && root.manualMode && !root.guided
                Layout.fillWidth: true
                spacing: Commons.Style.spacing.sm
                Tile.Label {
                  Layout.fillWidth: true
                  text: root.tr("Choose how Suflyor works")
                  font.pixelSize: Commons.Style.font.heading
                  font.bold: true
                }
                Repeater {
                  model: [
                    { title: root.tr("Cloud"), description: root.tr("Speech recognition and AI in the cloud: a quick start, needs keys and internet.") },
                    { title: root.tr("Fully local"), description: root.tr("AI and speech on this PC, offline; download models first.") },
                    { title: root.tr("Mixed"), description: root.tr("For example, speech on this PC and AI in the cloud; set up in Settings.") }
                  ]
                  delegate: Small.ModeOption {
                    id: option
                    required property var modelData
                    required property int index
                    Layout.fillWidth: true
                    title: modelData.title
                    description: modelData.description
                    selected: root.p("mode", 0) === index
                    onChosen: {
                      root.set("mode", option.index)
                      root.call("mode-selected", [option.index])
                    }
                  }
                }
                Small.Action {
                  text: root.tr("AI setup")
                  iconText: "\uf013"
                  onClicked: root.openSettings(11)
                }
              }
              Repeater {
                model: root.checks.length
                delegate: ColumnLayout {
                  id: checkPanel
                  required property int index
                  readonly property var modelData: root.checks[index]
                  visible: root.step === modelData.step
                  Layout.fillWidth: true
                  spacing: Commons.Style.spacing.lg
                  Tile.Label {
                    Layout.fillWidth: true
                    text: checkPanel.modelData.title
                    font.pixelSize: Commons.Style.font.heading
                    font.bold: true
                  }
                  Tile.Label { Layout.fillWidth: true; text: checkPanel.modelData.description }
                  GridLayout {
                    Layout.fillWidth: true
                    columns: cardPages.width < Commons.Style.space(390) ? 1 : 2
                    columnSpacing: Commons.Style.spacing.sm
                    rowSpacing: Commons.Style.spacing.sm
                    Small.Action {
                      enabled: checkPanel.modelData.level !== -1
                      text: checkPanel.modelData.button
                      iconText: "\uf021"
                      onClicked: root.call(checkPanel.modelData.callback)
                    }
                    Small.Action {
                      visible: checkPanel.modelData.step === 1
                      text: root.tr("Set up this computer")
                      iconText: "\uf019"
                      onClicked: root.call("manual-mode-cancelled")
                    }
                  }
                  Small.Action {
                    visible: checkPanel.modelData.step === 1 || checkPanel.modelData.step === 2
                    text: root.tr(checkPanel.modelData.step === 2 ? "Set up speech" : "Open settings")
                    iconText: "\uf013"
                    onClicked: root.openSettings(checkPanel.modelData.step === 1 ? 11 : 12)
                  }
                  Small.Action {
                    visible: checkPanel.modelData.step === 2 && root.p("gigaam-offer", false)
                    text: root.tr("Choose a local GigaAM model")
                    iconText: "\uf019"
                    onClicked: root.call("install-gigaam-clicked")
                  }
                  RowLayout {
                    Layout.fillWidth: true
                    spacing: Commons.Style.spacing.sm
                    Tile.Label {
                      Layout.alignment: Qt.AlignTop
                      Layout.maximumWidth: checkPanel.width * 0.38
                      text: root.levelText(checkPanel.modelData.level)
                      color: root.levelColor(checkPanel.modelData.level)
                      font.bold: true
                    }
                    Tile.Label {
                      Layout.fillWidth: true
                      text: root.tr("{}", [checkPanel.modelData.detail])
                    }
                  }
                  Tile.Label {
                    // suflyord's failure text already names the cause and the button; this
                    // covers only a failure that came without one.
                    visible: checkPanel.modelData.level === 4 && checkPanel.modelData.detail === ""
                    Layout.fillWidth: true
                    color: Commons.Color.urgent
                    text: root.tr("The check did not provide a failure reason. Press \"{}\" to try again.", [checkPanel.modelData.button])
                  }
                }
              }
              ColumnLayout {
                visible: root.step === 5
                Layout.fillWidth: true
                spacing: Commons.Style.spacing.lg
                Tile.Label {
                  Layout.fillWidth: true
                  text: root.tr("Stealth")
                  font.pixelSize: Commons.Style.font.heading
                  font.bold: true
                }
                RowLayout {
                  Layout.fillWidth: true
                  spacing: Commons.Style.spacing.sm
                  Tile.Label {
                    id: stealthLabel
                    Layout.fillWidth: true
                    text: root.tr("Hide Suflyor windows from screen capture")
                  }
                  Ui.ToggleSwitch {
                    id: stealth
                    checked: root.p("stealth-on", false)
                    activeFocusOnTab: true
                    Accessible.role: Accessible.CheckBox
                    Accessible.name: stealthLabel.text
                    Accessible.checked: checked
                    function toggle() {
                      var next = !checked
                      root.set("stealth-on", next)
                      root.call("stealth-toggled", [next])
                    }
                    onToggled: toggle()
                    Keys.onSpacePressed: toggle()
                    Keys.onReturnPressed: toggle()
                    Keys.onEnterPressed: toggle()
                    hasCursor: activeFocus
                  }
                }
                Tile.Label {
                  visible: root.protectionMissing
                  Layout.fillWidth: true
                  text: root.tr("Capture hiding unavailable")
                  color: Commons.Color.urgent
                  font.bold: true
                }
                Tile.Label {
                  Layout.fillWidth: true
                  text: root.tr("Hyprland masks Suflyor windows and its bar mark with black rectangles in supported captures. It does not reveal the desktop behind them. Suflyor hides its own surfaces for its own screenshots. Other capture methods may ignore the rule.")
                }
              }
              ColumnLayout {
                visible: root.step === 6
                Layout.fillWidth: true
                spacing: Commons.Style.spacing.lg
                Tile.Label {
                  Layout.fillWidth: true
                  text: root.tr(root.verified ? "Done" : root.needsAttention
                      ? "Almost done: check the marked items" : "Setup is not finished")
                  font.pixelSize: Commons.Style.font.heading
                  font.bold: true
                }
                Repeater {
                  // Keep hidden rows out of layout negotiation. The breakpoint
                  // uses the viewport-backed page width, independent of the grid.
                  model: root.step === 6 ? root.checks.length : 0
                  delegate: GridLayout {
                    id: summaryRow
                    required property int index
                    readonly property var modelData: root.checks[index]
                    Layout.fillWidth: true
                    columns: cardPages.width < Commons.Style.space(440) ? 2 : 3
                    columnSpacing: Commons.Style.spacing.sm
                    rowSpacing: Commons.Style.spacing.xs
                    Tile.Label {
                      Layout.preferredWidth: Commons.Style.space(112)
                      Layout.minimumWidth: 0
                      Layout.fillWidth: summaryRow.columns === 2
                      Layout.alignment: Qt.AlignTop
                      text: summaryRow.modelData.step === 2 ? root.tr("STT") : summaryRow.modelData.title
                      color: Commons.Util.alpha(Commons.Color.foreground, 0.85)
                    }
                    Tile.Label {
                      Layout.preferredWidth: Commons.Style.space(124)
                      Layout.minimumWidth: 0
                      Layout.alignment: Qt.AlignTop
                      text: root.levelText(summaryRow.modelData.level)
                      color: root.levelColor(summaryRow.modelData.level)
                      font.bold: true
                    }
                    Tile.Label {
                      Layout.fillWidth: true
                      Layout.columnSpan: summaryRow.columns === 2 ? 2 : 1
                      Layout.minimumWidth: 0
                      visible: text !== "" && text !== "—" && text !== summaryRow.modelData.title
                        && text !== root.levelText(summaryRow.modelData.level)
                        && !(summaryRow.modelData.level === 0 && text === root.tr("Done"))
                      text: summaryRow.modelData.summary
                    }
                  }
                }
                Tile.Label {
                  visible: root.protectionMissing
                  Layout.fillWidth: true
                  text: root.tr("Capture hiding unavailable")
                  color: Commons.Color.urgent
                  font.bold: true
                }
                Small.Action {
                  text: root.tr("Open diagnostics")
                  iconText: "\uf0f1"
                  onClicked: root.call("open-diagnostics")
                }
              }
            }
          }
        }
        Item {
          id: navigation
          visible: !root.guided
          Layout.fillWidth: true
          // Keep the last step's finish target separate from Back even during a step change.
          readonly property real gap: Commons.Style.spacing.sm
          readonly property int columns: root.step === 6 ? 2 : 3
          readonly property real cell: Math.max(0, Math.floor((width + gap) / columns) - gap)
          Layout.minimumHeight: implicitHeight
          implicitHeight: Math.max(backAction.Layout.minimumHeight,
                                   root.step === 6 ? finishAction.implicitHeight
                                                   : Math.max(skipAction.implicitHeight, nextAction.implicitHeight))
          Small.Action {
            id: backAction
            width: navigation.cell
            height: navigation.height
            text: root.tr("Back")
            iconText: navigation.width < Commons.Style.space(380) ? "" : "\uf060"
            enabled: (root.step > 0 || root.manualMode) && !root.p("setup-busy", false)
            onClicked: root.call(root.step === 0 ? "manual-mode-cancelled" : "nav-back")
          }
          Small.Action {
            id: skipAction
            visible: root.step < 6
            x: navigation.cell + navigation.gap
            width: navigation.cell
            height: navigation.height
            text: root.tr("Skip")
            iconText: navigation.width < Commons.Style.space(380) ? "" : "\uf051"
            enabled: !root.p("setup-busy", false)
            onClicked: root.call("nav-skip")
          }
          Small.Action {
            id: nextAction
            visible: root.step < 6
            x: 2 * (navigation.cell + navigation.gap)
            width: Math.max(0, navigation.width - x)
            height: navigation.height
            text: root.tr("Next")
            iconText: navigation.width < Commons.Style.space(380) ? "" : "\uf061"
            selected: true
            enabled: !root.p("setup-busy", false)
            onClicked: root.call("nav-next")
          }
          Small.Action {
            id: finishAction
            visible: root.step === 6
            x: navigation.cell + navigation.gap
            width: Math.max(0, navigation.width - x)
            height: navigation.height
            text: root.tr(root.verified ? "Start working" : "Start anyway")
            iconText: navigation.width < Commons.Style.space(380) ? "" : "\uf04b"
            selected: true
            onClicked: root.call("finished")
          }
        }
      }
    }
  }
}
