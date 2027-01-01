pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import qs.Commons as Commons
import "../tile" as Tile
import "small" as Small
import "../settings/controls" as C

Item {
  id: root
  property var win
  property var service
  function call(name, args) { if (win && service) service.client.call(win.winId, name, args || []) }
  function tr(text, args) { return service ? service.tr(text, args || []) : "" }
  readonly property bool mac: {
    if (!service) return false
    var revision = service.client.globalsRev
    return service.client.globals["Platform.is-macos"] === true
  }
  readonly property var labels: win ? win.prop("shortcut-labels", []) : []
  C.ShortcutActions { id: actions; service: root.service }
  readonly property var icons: [
    { glyph: "\uf130", description: root.tr("Microphone: turn recording of your voice on or off") },
    { glyph: "\uf028", description: root.tr("System audio: turn recording of the other side on or off") },
    { glyph: root.tr("ask"), description: root.tr("Hold to ask by voice; swipe up so you do not have to hold") },
    { glyph: root.tr("grab"), description: root.tr("Hold to send the other side's last words to AI; swipe up so you do not have to hold") },
    { glyph: "\uf04b", description: root.tr("Start or end the session: transcript and auto-tips") },
    { glyph: root.tr("$0.000"), description: root.tr("Session cost (cloud AI only)") },
    { glyph: "\uf070", description: root.tr("Stealth: hide Suflyor windows from screen capture") },
    { glyph: "\uf06d", description: root.tr("Frequent auto-tiles: answer more phrases") },
    { glyph: "\uf09c", description: root.tr("Tile lock: keep listening without opening new tiles") },
    { glyph: "\uf187", description: root.tr("Session archive (also {})", [root.labels[12]]) },
    { glyph: "\uf15c", description: root.tr("Meeting summary: participants, topics, decisions, tasks") },
    { glyph: "\uf040", description: root.tr("Write a question as text") },
    { glyph: "\uf067", description: root.tr("New tile from the last phrase (also {})", [root.labels[3]]) },
    { glyph: "\uf030", description: root.tr("Screenshot a region, AI answers (also {})", [root.labels[4]]) },
    { glyph: "\uf013", description: root.tr("Settings") },
    { glyph: "\uf059", description: root.tr("This help (also {})", [root.labels[11]]) },
    { glyph: "\uf021", description: root.tr("Restart Suflyor (two clicks; settings are kept)") },
    { glyph: "\uf068", description: root.tr("Compact mode: only the main buttons") },
    { glyph: "\uf00d", description: root.tr("Quit (two clicks)") }
  ]
  Small.Surface {
    anchors.fill: parent
    view: root
    closeCallback: "cancelled"
    title: root.tr("Help")
    Controls.ScrollView {
      id: viewport
      anchors.fill: parent
      contentWidth: availableWidth
      Connections {
        target: root.win
        function onVisibleChanged() {
          const page = viewport.contentItem as Flickable
          if (root.win.visible && page) page.contentY = page.originY
        }
      }
      Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff
      ColumnLayout {
        width: Math.max(0, viewport.availableWidth - Commons.Style.spacing.lg)
        spacing: Commons.Style.spacing.sm
        Tile.Label { Layout.fillWidth: true; text: root.tr("Hotkeys"); color: Commons.Color.accent; font.bold: true }
        ColumnLayout {
          Layout.fillWidth: true
          spacing: 0
          Repeater {
            model: root.labels
            delegate: Small.ReferenceRow {
              required property var modelData
              Layout.fillWidth: true
              keyRow: true
              required property int index
              glyph: modelData.replace(/\+/g, "+\u200b")
              description: actions.label(index)
            }
          }
        }
        Tile.Label { Layout.fillWidth: true; text: root.tr("Super is the Windows key. Hold the shortcut to record, then release it to ask. If another application uses a shortcut, Suflyor leaves it unchanged; see Diagnostics.") }
        Item { implicitHeight: Commons.Style.spacing.lg }
        // On Omarchy Suflyor lives in the bar: the widget replaces the floating bar,
        // so its grip and hide-to-tray rows of help.slint do not apply here.
        Tile.Label { Layout.fillWidth: true; text: root.tr("Suflyor in the Omarchy bar"); font.bold: true; color: Commons.Color.accent; }
        Repeater {
          model: [
            { description: root.tr("Click: open the Suflyor panel") },
            { description: root.tr("Right click: start or stop the session") },
            { description: root.tr("Middle click: write a question") },
          ]
          delegate: Small.ReferenceRow {
            required property var modelData
            Layout.fillWidth: true
            brandMark: true
            description: modelData.description
          }
        }
        Item { implicitHeight: Commons.Style.spacing.lg }
        Tile.Label { Layout.fillWidth: true; text: root.tr("How it works"); font.bold: true; color: Commons.Color.accent; }
        Tile.Label { Layout.fillWidth: true; text: root.tr("1) Start capture — press start on the bar. The mic records you; system audio records the other side."); }
        Tile.Label {
          Layout.fillWidth: true
          text: root.labels[0] === root.tr("Unavailable")
            ? root.tr("2) Hold ask to ask by voice or grab to send the other person's last words to AI.")
            : root.tr("2) Get help — hold ask to ask by voice, hold grab to send the other side's last words to AI, or press {}. Answers appear in tiles.", [root.labels[0]])
        }
        Tile.Label { Layout.fillWidth: true; text: root.tr("3) Stop and review — click the timer with the stop icon ('Stop session'), then open the session archive ({}) for transcripts and summaries.", [root.labels[12]]); }
        Tile.Label {
          Layout.fillWidth: true
          visible: !root.mac
          text: root.tr("The outline shows the action. Thin blue asks AI, gold translates and thick green reads text. Press Esc to cancel.")
        }
        Tile.Label {
          Layout.fillWidth: true
          visible: root.labels.length > 16 && root.labels[16] !== root.tr("Unavailable")
          text: visible ? root.tr("Taking a break? {} pauses and resumes the same session. Pause the video separately.", [root.labels[16]]) : ""
        }
        Item { implicitHeight: Commons.Style.spacing.lg }
        Tile.Label { Layout.fillWidth: true; text: root.tr("Bar icons"); font.bold: true; color: Commons.Color.accent; }
        Small.ReferenceRow { Layout.fillWidth: true; header: true; glyph: root.tr("Icon"); description: root.tr("What it does") }
        Repeater {
          model: root.icons
          delegate: Small.ReferenceRow {
            required property var modelData
            Layout.fillWidth: true
            glyph: modelData.glyph
            description: modelData.description
          }
        }
        Item { implicitHeight: Commons.Style.spacing.lg }
        Tile.Label { Layout.fillWidth: true; text: root.tr("Record gestures"); color: Commons.Color.accent; font.bold: true; }
        Tile.Label { Layout.fillWidth: true; text: root.tr("Hold a record button to record, release to send. While holding, swipe up to lock; releasing keeps recording. Click stop to send."); }
        Item { implicitHeight: Commons.Style.spacing.lg }
        Tile.Label { Layout.fillWidth: true; text: root.tr("Local model and vision"); color: Commons.Color.accent; font.bold: true; }
        Tile.Label { Layout.fillWidth: true; text: root.tr("The answer model is chosen in Settings → AI models, the screenshot model in Settings → Screenshots ({}). Speech recognition is set up in Settings → STT.", [root.labels[4]]); }
        Item { implicitHeight: Commons.Style.spacing.lg }
        Tile.Label { Layout.fillWidth: true; text: root.tr("Read-aloud · recognition · compact mode"); color: Commons.Color.accent; font.bold: true; }
        Tile.Label {
          Layout.fillWidth: true
          text: root.mac ? root.tr("{} — read the selected text aloud; {} — recognize a screen region with Apple Vision and read it; {} — pause/resume. Voices are configured in Settings → TTS; Apple Vision is built into macOS. Compact reader mode uses the collapse chip on the bar. Listening mode in Settings → Auto-tiles mutes automatic tiles.", [root.labels[7], root.labels[8], root.labels[9]])
            : root.tr("{} reads selected text. {} and {} both read a screen region. {} pauses or resumes. Set up voices in Settings → TTS. Check the Tesseract language packs in Settings → Components.", [root.labels[7], root.labels[6], root.labels[8], root.labels[9]])
        }
      }
    }
  }
}
