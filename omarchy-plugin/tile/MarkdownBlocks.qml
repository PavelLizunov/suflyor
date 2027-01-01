pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import qs.Ui as Ui
import "../icons" as Icons
import qs.Commons as Commons

Column {
  id: root
  required property var view
  spacing: Commons.Style.spacing.sm

  component PartSpeaker: ActionButton {
    required property int blockIndex
    required property string bodyText
    visible: root.view.p("can-speak", false) && !root.view.p("plain-notice", false) && bodyText !== ""
    implicitWidth: Commons.Style.space(24)
    implicitHeight: Commons.Style.space(24)
    Layout.alignment: Qt.AlignTop
    iconText: "\uf028"
    foreground: hot ? Commons.Color.accent : Commons.Util.alpha(Commons.Color.foreground, 0.86)
    label: root.view.service.tr("Read this part aloud", [])
    onClicked: root.view.call("speak-part-clicked", [blockIndex, bodyText])
  }

  component MarkButton: Item {
    id: mark
    required property int blockIndex
    property bool marked: false
    implicitWidth: Commons.Style.space(24)
    implicitHeight: Commons.Style.space(24)
    Accessible.role: Accessible.Button
    Accessible.name: root.view.service.tr(mark.marked ? "Remove this mark" : "Select this part for memory", [])
    Accessible.onPressAction: root.view.call("toggle-block-marked", [mark.blockIndex, false])
    Accessible.checkable: true
    Accessible.checked: marked
    activeFocusOnTab: true
    function toggle(event) {
      event.accepted = true
      if (!event.isAutoRepeat) root.view.call("toggle-block-marked", [mark.blockIndex, !!(event.modifiers & Qt.ShiftModifier)])
    }
    Keys.onSpacePressed: function(event) { mark.toggle(event) }
    Keys.onReturnPressed: function(event) { mark.toggle(event) }
    Keys.onEnterPressed: function(event) { mark.toggle(event) }
    Rectangle {
      anchors.fill: parent
      radius: Commons.Style.cornerRadius
      color: mark.marked || touch.containsMouse ? Commons.Style.selectedAccentFill : "transparent"
      border.width: mark.activeFocus || mark.marked ? 1 : 0
      border.color: mark.activeFocus ? Commons.Color.foreground : Commons.Color.accent
      Icons.ProjectIcon {
        anchors.centerIn: parent
        name: mark.marked ? "check" : "star"
        color: mark.marked || touch.containsMouse ? Commons.Color.accent : Commons.Util.alpha(Commons.Color.foreground, 0.86)
        Accessible.ignored: true
      }
    }
    MouseArea {
      id: touch
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      property bool shiftLatched: false
      onPressed: function(mouse) { shiftLatched = !!(mouse.modifiers & Qt.ShiftModifier) }
      onClicked: root.view.call("toggle-block-marked", [mark.blockIndex, shiftLatched])
    }
  }

  Repeater {
    model: root.view.p("blocks", [])
    delegate: Column {
      id: block
      required property var modelData
      required property int index
      readonly property int kind: modelData.kind
      readonly property bool code: kind === 5 && modelData.lang !== "user"
      readonly property bool userTurn: kind === 5 && modelData.lang === "user"
      readonly property bool boxed: kind === 5 || kind === 7
      width: root.width
      spacing: Commons.Style.spacing.sm
      visible: kind >= 0 && kind <= 7

      Ui.PanelSeparator { visible: block.kind === 6; width: block.width }
      Rectangle {
        visible: block.kind !== 6 && block.kind >= 0 && block.kind <= 7
        width: block.width
        height: body.implicitHeight + (block.boxed ? Commons.Style.spacing.lg * 2 : 0)
        color: block.userTurn ? Commons.Style.selectedAccentFill : block.boxed ? Commons.Color.menu.background : "transparent"
        border.width: block.boxed ? 1 : 0
        border.color: block.userTurn ? Commons.Color.accent : Commons.Style.normalBorderColor
        radius: Commons.Style.cornerRadius
        clip: true
        ColumnLayout {
          id: body
          x: block.boxed ? Commons.Style.spacing.lg : 0
          y: block.boxed ? Commons.Style.spacing.lg : 0
          width: parent.width - x * 2
          spacing: Commons.Style.spacing.sm
          Label {
            visible: block.userTurn
            text: root.view.service.tr("You", [])
            color: Commons.Color.accent
            font.pixelSize: Commons.Style.font.caption
            font.bold: true
          }
          RowLayout {
            visible: block.code
            Layout.fillWidth: true
            Label {
              Layout.fillWidth: true
              text: block.modelData.lang || root.view.service.tr("Code", [])
              color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
              font.pixelSize: Commons.Style.font.caption
              elide: Text.ElideRight
              wrapMode: Text.NoWrap
            }
            ActionButton {
              implicitWidth: Commons.Style.space(24)
              implicitHeight: Commons.Style.space(24)
              readonly property bool copied: root.view.p("copied-block-index", -1) === block.index
              iconText: copied ? "\uf00c" : "\uf0c5"
              label: root.view.service.tr(copied ? "copied" : "Copy code", [])
              foreground: copied ? Commons.Color.accent : Commons.Util.alpha(Commons.Color.foreground, 0.86)
              onClicked: root.view.call("copy-block-clicked", [block.index, block.modelData.text])
            }
            PartSpeaker { blockIndex: block.index; bodyText: block.modelData.text }
            MarkButton { blockIndex: block.index; marked: !!block.modelData.marked }
          }
          RowLayout {
            Layout.fillWidth: true
            spacing: Commons.Style.spacing.sm
            Layout.leftMargin: block.kind === 4 ? Commons.Style.spacing.xxl : 0
            Label {
              visible: block.kind === 4
              text: "•"
              color: Commons.Color.accent
              Layout.alignment: Qt.AlignTop
            }
            Flickable {
              id: line
              Layout.fillWidth: true
              Layout.minimumWidth: 0
              readonly property bool wide: bodyText.noWrap && contentWidth > width
              implicitHeight: bodyText.implicitHeight + (wide ? root.view.gutter : 0)
              contentHeight: height
              contentWidth: bodyText.noWrap ? Math.max(width, bodyText.implicitWidth + 2) : width
              clip: wide
              interactive: wide
              flickableDirection: Flickable.HorizontalFlick
              boundsBehavior: Flickable.StopAtBounds
              Controls.ScrollBar.horizontal: Controls.ScrollBar {
                policy: line.wide ? Controls.ScrollBar.AlwaysOn : Controls.ScrollBar.AlwaysOff
              }
              SelectableText {
                id: bodyText
                width: line.contentWidth
                service: root.view.service
                onInteracted: root.view.interact()
                onMenuOpenChanged: root.view.openMenus += menuOpen ? 1 : -1
                text: block.modelData["display-text"]
                sourceText: block.modelData.text
                noWrap: block.code || block.kind === 7
                font.family: noWrap ? "monospace" : Commons.Style.font.family
                font.pixelSize: block.kind === 1 ? Commons.Style.font.heading
                  : block.kind === 2 ? Commons.Style.font.title
                  : block.kind === 3 ? Commons.Style.font.subtitle
                  : noWrap ? Commons.Style.font.bodySmall : Commons.Style.font.body
                font.bold: block.kind >= 1 && block.kind <= 3
                onCursorRectangleChanged: {
                  if (!line.wide || !activeFocus) return
                  const x = cursorRectangle.x
                  line.contentX = Math.max(0, Math.min(line.contentWidth - line.width,
                    Math.min(x, Math.max(line.contentX, x + cursorRectangle.width + 2 - line.width))))
                }
                onCapture: function(anchor, cursor) { root.view.call("capture-selection", [block.index, anchor, cursor]) }
              }
            }
            PartSpeaker {
              // The code header has its own speaker. A prompt is not an answer.
              blockIndex: block.index
              bodyText: block.kind === 5 || block.kind === 6 ? "" : block.modelData.text
            }
            MarkButton {
              visible: (block.kind === 0 || block.kind === 4) && !root.view.p("plain-notice", false)
              Layout.alignment: Qt.AlignTop
              blockIndex: block.index
              marked: !!block.modelData.marked
            }
          }
        }
      }
    }
  }

  Column {
    width: root.width
    visible: root.view.p("answer-terms", []).length > 0
    spacing: Commons.Style.spacing.sm
    topPadding: Commons.Style.spacing.lg
    Ui.PanelSectionHeader { text: root.view.service.tr("Terms", []); foreground: Commons.Util.alpha(Commons.Color.foreground, 0.86) }
    TermRows {
      width: parent.width
      rows: root.view.p("answer-terms", [])
      current: root.view.p("term-path", []).length ? root.view.p("term-path", [])[0] : ""
      onPicked: function(term) { root.view.call("term-opened", [term, false]) }
    }
  }
}
