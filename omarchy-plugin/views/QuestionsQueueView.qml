pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import qs.Commons as Commons
import "../tile" as Tile
import "archive" as Archive

FocusScope {
  id: root
  property var win: null
  property var service: null
  implicitWidth: Commons.Style.space(650)
  implicitHeight: Commons.Style.space(590)
  focus: true

  function p(name, fallback) { return root.win ? root.win.prop(name, fallback) : fallback }
  function tr(msgid, args) { return root.service ? root.service.tr(msgid, args || []) : msgid }
  function call(name, args) {
    if (root.win && root.service) root.service.client.call(root.win.winId, name, args || [])
  }
  function selectTab(index) {
    if (!root.win || !root.service) return
    root.service.client.set(root.win.winId, "active-tab", index)
    root.call("tab-changed")
  }
  function detectorStatus(state) {
    switch (state) {
    case 1: return root.tr("Rules active")
    case 2: return root.tr("Loading model (rules active)")
    case 3: return root.tr("T-Decision active")
    case 4: return root.tr("Fallback to rules")
    case 5: return root.tr("Waiting for speaker")
    case 6: return root.tr("Paused")
    case 7: return root.tr("Question queue will start with the next session")
    default: return root.tr("Start a session to collect questions")
    }
  }
  function reviewReason(reason) {
    switch (reason) {
    case 0: return root.tr("Unclear meaning")
    case 1: return root.tr("Ambiguous transcript")
    case 2: return root.tr("Missing referent")
    case 3: return root.tr("Incomplete pause")
    case 4: return root.tr("Ambiguous tile target")
    default: return root.tr("Matched by rules")
    }
  }

  readonly property int activeTab: p("active-tab", 0)
  readonly property bool reviewing: activeTab === 1
  readonly property bool showingTranscript: activeTab === 2
  readonly property var questionRows: showingTranscript ? [] : p(reviewing ? "review-items" : "ready-items", [])
  readonly property var transcriptRows: p("transcript-rows", [])
  readonly property string selectedKey: p("selected-key", "")
  readonly property bool showingOriginal: !showingTranscript && selectedKey !== ""
  readonly property string contextText: p("context-text", "")
  readonly property int selectedTargetNumber: p("selected-target-number", 0)
  readonly property int scrollGutter: Commons.Style.space(14)

  onActiveTabChanged: if (questions) questions.positionViewAtBeginning()
  onSelectedKeyChanged: if (originalScroll) originalScroll.contentY = 0
  Keys.onEscapePressed: function(event) {
    root.call("close-requested")
    event.accepted = true
  }
  function focusWindow() { root.forceActiveFocus() }
  onWinChanged: if (win) Qt.callLater(root.focusWindow)
  Connections {
    target: root.win
    function onFocusRequested() { root.focusWindow() }
    function onVisibleChanged() { if (root.win.visible) root.focusWindow() }
  }

  component Note: Tile.Label {
    color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
    font.pixelSize: Commons.Style.font.caption
    wrapMode: Text.Wrap
  }

  Rectangle {
    anchors.fill: parent
    clip: true
    color: Commons.Color.background
    border.color: Commons.Style.normalBorderColor
    radius: Commons.Style.cornerRadius

    ColumnLayout {
      anchors.fill: parent
      anchors.margins: Commons.Style.spacing.xxl
      spacing: Commons.Style.spacing.sm

      Archive.Header {
        Layout.fillWidth: true
        view: root
        icon: "\uf059"
        title: root.tr("Live questions queue")
      }
      RowLayout {
        Layout.fillWidth: true
        spacing: Commons.Style.spacing.xs
        Repeater {
          model: [
            root.tr("Ready ({})", [root.p("ready-count", 0)]),
            root.tr("Needs review ({})", [root.p("review-count", 0)]),
            root.tr("Live transcript")
          ]
          delegate: Archive.Action {
            required property int index
            required property string modelData
            text: modelData
            selected: root.activeTab === index
            Accessible.checkable: true
            Accessible.checked: selected
            onClicked: root.selectTab(index)
          }
        }
      }
      Note {
        Layout.fillWidth: true
        text: root.detectorStatus(root.p("detector-state", 0))
      }
      Note {
        Layout.fillWidth: true
        visible: root.p("overflowed", false)
        text: root.tr("Older queue items were evicted")
      }
      Note {
        Layout.fillWidth: true
        visible: root.p("dispatch-failed", false)
        color: Commons.Color.urgent
        text: root.tr("Could not send this question. Try again or choose New tile.")
      }
      Note {
        Layout.fillWidth: true
        visible: root.showingTranscript ? root.transcriptRows.length === 0 : root.questionRows.length === 0
        text: root.showingTranscript ? root.tr("Live speech will appear here while a session is running.")
          : root.reviewing ? root.tr("No questions need review.") : root.tr("No ready questions yet.")
      }

      ListView {
        id: questions
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumHeight: 0
        visible: !root.showingTranscript
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        spacing: Commons.Style.spacing.xs
        // Keep the viewport stable when the daemon republishes row data.
        model: root.questionRows.length
        Controls.ScrollBar.vertical: Controls.ScrollBar { policy: Controls.ScrollBar.AsNeeded }
        delegate: Rectangle {
          id: questionRow
          required property int index
          readonly property var item: root.questionRows[index] || ({})
          readonly property string questionKey: item.key || ""
          readonly property int targetNumber: item["target-number"] || 0
          readonly property int answeredNumber: item["answered-number"] || 0
          readonly property bool sending: item.sending === true
          readonly property bool inspected: questionKey !== "" && questionKey === root.selectedKey
          readonly property bool canAnswer: !root.reviewing && answeredNumber === 0
          width: Math.max(0, questions.width - root.scrollGutter)
          height: questionBody.implicitHeight + Commons.Style.spacing.sm * 2
          radius: Commons.Style.cornerRadius
          color: Qt.alpha(Commons.Color.foreground, 0.04)
          border.color: inspected ? Commons.Color.accent : Commons.Style.normalBorderColor

          ColumnLayout {
            id: questionBody
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: Commons.Style.spacing.sm
            spacing: Commons.Style.spacing.xs

            Tile.Label {
              Layout.fillWidth: true
              text: questionRow.item.question || ""
              wrapMode: Text.Wrap
              maximumLineCount: 2
              elide: Text.ElideRight
            }
            Flow {
              id: reasons
              Layout.fillWidth: true
              spacing: Commons.Style.spacing.xs
              visible: root.reviewing && (questionRow.item.reasons || []).length > 0
              Repeater {
                model: root.reviewing ? (questionRow.item.reasons || []) : []
                delegate: Rectangle {
                  id: reason
                  required property int modelData
                  width: Math.min(reasons.width, reasonLabel.implicitWidth)
                  height: reasonLabel.implicitHeight
                  radius: Commons.Style.cornerRadius
                  color: Commons.Color.background
                  Note {
                    id: reasonLabel
                    width: parent.width
                    leftPadding: Commons.Style.spacing.xs
                    rightPadding: Commons.Style.spacing.xs
                    text: root.reviewReason(reason.modelData)
                  }
                }
              }
            }
            Note {
              Layout.fillWidth: true
              visible: text !== ""
              text: questionRow.answeredNumber > 0 ? root.tr("Answered in Tile #{}", [questionRow.answeredNumber])
                : questionRow.targetNumber > 0 && questionRow.item["target-busy"] ? root.tr("Tile #{} is busy", [questionRow.targetNumber])
                : questionRow.targetNumber > 0 ? root.tr("Target: Tile #{} - {}", [questionRow.targetNumber, questionRow.item["target-title"] || ""])
                : ""
              color: questionRow.answeredNumber > 0 ? Commons.Color.accent : Commons.Util.alpha(Commons.Color.foreground, 0.88)
              wrapMode: Text.NoWrap
              elide: Text.ElideRight
            }
            RowLayout {
              Layout.fillWidth: true
              spacing: Commons.Style.spacing.xs
              Archive.Action {
                visible: questionRow.canAnswer
                enabled: !questionRow.sending && !questionRow.item["target-busy"]
                text: questionRow.sending ? root.tr("Sending...")
                  : questionRow.targetNumber > 0 ? root.tr("-> Tile #{}", [questionRow.targetNumber]) : root.tr("Answer")
                onClicked: root.call("answer-requested", [questionRow.questionKey, questionRow.targetNumber > 0])
              }
              Archive.Action {
                visible: questionRow.canAnswer && questionRow.targetNumber > 0
                enabled: !questionRow.sending
                text: root.tr("New tile")
                onClicked: root.call("answer-requested", [questionRow.questionKey, false])
              }
              Archive.Action {
                text: questionRow.inspected ? root.tr("Hide original") : root.reviewing ? root.tr("Show original") : root.tr("Original")
                onClicked: root.call("inspection-requested", [questionRow.questionKey])
              }
              Tile.ActionButton {
                text: root.tr("x")
                label: root.tr("Dismiss")
                onClicked: root.call("dismiss-requested", [questionRow.questionKey])
              }
            }
          }
        }
      }

      ListView {
        id: transcript
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumHeight: 0
        visible: root.showingTranscript
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        spacing: Commons.Style.spacing.sm
        model: root.showingTranscript ? root.transcriptRows.length : 0
        Controls.ScrollBar.vertical: Controls.ScrollBar { policy: Controls.ScrollBar.AsNeeded }
        delegate: Column {
          id: transcriptRow
          required property int index
          readonly property var row: root.transcriptRows[index] || ({})
          width: Math.max(0, transcript.width - root.scrollGutter)
          spacing: Commons.Style.spacing.xs
          Note {
            width: parent.width
            text: (transcriptRow.row["offset-label"] || "") + "  " + root.tr(transcriptRow.row.mic ? "Microphone" : "System audio")
          }
          Tile.Label { width: parent.width; wrapMode: Text.Wrap; text: transcriptRow.row.text || "" }
        }
      }

      Flickable {
        id: originalScroll
        Layout.fillWidth: true
        Layout.minimumHeight: 0
        Layout.preferredHeight: Math.min(Commons.Style.space(132), root.height * 0.27)
        visible: root.showingOriginal
        contentWidth: width
        contentHeight: originalBody.implicitHeight
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.VerticalFlick
        Controls.ScrollBar.vertical: Controls.ScrollBar { policy: Controls.ScrollBar.AsNeeded }
        Column {
          id: originalBody
          width: Math.max(0, originalScroll.width - root.scrollGutter)
          spacing: Commons.Style.spacing.xs
          Note { width: parent.width; text: root.tr("Original speech") }
          Tile.Label { width: parent.width; wrapMode: Text.Wrap; text: root.p("original-text", "") }
          Note { width: parent.width; visible: root.contextText !== ""; text: root.tr("Cited context") }
          Tile.Label { width: parent.width; visible: root.contextText !== ""; wrapMode: Text.Wrap; text: root.contextText }
        }
      }
      RowLayout {
        Layout.fillWidth: true
        spacing: Commons.Style.spacing.xs
        visible: root.showingOriginal && root.reviewing && root.p("selected-answerable", false)
        Archive.Action {
          visible: root.selectedTargetNumber > 0
          enabled: !root.p("selected-target-busy", false)
          text: enabled ? root.tr("-> Tile #{}", [root.selectedTargetNumber]) : root.tr("Tile #{} is busy", [root.selectedTargetNumber])
          onClicked: root.call("answer-requested", [root.selectedKey, true])
        }
        Archive.Action {
          text: root.tr("New tile")
          onClicked: root.call("answer-requested", [root.selectedKey, false])
        }
      }
    }
  }
}
