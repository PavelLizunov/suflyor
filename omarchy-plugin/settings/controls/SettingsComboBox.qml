pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls.Basic as Controls
import qs.Commons as Commons

// The shell dropdown opens below its trigger even at the bottom of a layer
// surface. Size this menu in the containing window, outside any card's clip.
Item {
  id: root
  property var model: []
  property int currentIndex: -1
  property bool preferAbove: false
  readonly property var hostWindow: Window.window
  property string accessibleName: parent && parent.parent instanceof SettingsRow ? (parent.parent as SettingsRow).label : ""
  signal selected(int index)

  readonly property bool layoutManaged: parent instanceof RowLayout || parent instanceof ColumnLayout || parent instanceof GridLayout
  implicitWidth: Commons.Style.spacing.dropdownWidth
  implicitHeight: Commons.Style.spacing.controlHeight
  width: layoutManaged ? implicitWidth : parent ? parent.width : implicitWidth
  height: implicitHeight
  opacity: enabled ? 1 : 0.5

  Controls.ComboBox {
    id: control
    anchors.fill: parent
    model: root.model
    currentIndex: root.currentIndex
    enabled: count > 0
    hoverEnabled: true
    wheelEnabled: false
    Accessible.name: root.accessibleName || displayText
    leftPadding: Commons.Style.spacing.controlPaddingX
    rightPadding: indicator.width + 2 * Commons.Style.spacing.controlPaddingX
    topPadding: 0
    bottomPadding: 0
    onActivated: function(index) {
      if (index >= 0 && index < count) root.selected(index)
      // The daemon may reject a selection or supply a different model later.
      currentIndex = Qt.binding(function() { return root.currentIndex })
    }
    Keys.onPressed: function(event) {
      if (!popup.visible && (event.key === Qt.Key_Down || event.key === Qt.Key_Up || event.text === "j")) {
        popup.open()
        event.accepted = true
      }
    }
    background: Rectangle {
      radius: Commons.Style.cornerRadius
      color: control.hovered || control.down ? Commons.Style.hoverFill : Commons.Color.background
      border.color: control.activeFocus || control.down ? Commons.Color.accent : Commons.Style.normalBorderColor
    }
    contentItem: Text {
      text: control.displayText
      textFormat: Text.PlainText
      font.family: Commons.Style.font.family
      font.pixelSize: Commons.Style.font.body
      color: Commons.Color.foreground
      elide: Text.ElideRight
      verticalAlignment: Text.AlignVCenter
    }
    indicator: Text {
      x: control.width - width - Commons.Style.spacing.controlPaddingX
      y: Math.round((control.height - height) / 2)
      text: control.popup.visible ? "\uf106" : "\uf107"
      font.family: Commons.Style.font.family
      font.pixelSize: Commons.Style.font.body
      color: Commons.Color.foreground
    }
    delegate: Controls.ItemDelegate {
      id: option
      required property int index
      required property var modelData
      width: menu.availableWidth
      height: Math.max(Commons.Style.spacing.popupRowHeight, caption.implicitHeight + 2 * Commons.Style.spacing.xs)
      leftPadding: Commons.Style.spacing.controlPaddingX
      rightPadding: Commons.Style.space(14)
      topPadding: 0
      bottomPadding: 0
      hoverEnabled: true
      highlighted: control.highlightedIndex === index
      Accessible.name: String(modelData)
      contentItem: Text {
        id: caption
        text: String(option.modelData)
        textFormat: Text.PlainText
        font.family: Commons.Style.font.family
        font.pixelSize: Commons.Style.font.body
        font.bold: option.index === root.currentIndex
        color: Commons.Color.popups.text
        wrapMode: Text.Wrap
        verticalAlignment: Text.AlignVCenter
      }
      background: Rectangle {
        color: option.highlighted ? Commons.Style.hoverFillFor(Commons.Color.popups.text, Commons.Color.accent) : "transparent"
        Rectangle {
          visible: option.index === root.currentIndex
          width: Commons.Style.space(3)
          height: parent.height
          color: Commons.Color.accent
        }
      }
    }
    popup: Controls.Popup {
      id: menu
      readonly property int gap: Commons.Style.spacing.xxs
      property real room: 0
      property bool above: false
      y: above ? -height - gap : control.height + gap
      width: control.width
      height: Math.min(room, 2 * padding + Math.max(options.contentHeight, control.count * Commons.Style.spacing.popupRowHeight),
                       2 * padding + 9 * Commons.Style.spacing.popupRowHeight)
      margins: 0
      padding: Commons.Style.space(2)
      closePolicy: Controls.Popup.CloseOnPressOutsideParent | Controls.Popup.CloseOnEscape
      onAboutToShow: {
        const top = control.mapToItem(null, 0, 0).y
        const up = Math.max(0, top - gap)
        const down = Math.max(0, (root.hostWindow ? root.hostWindow.height : 0) - top - control.height - gap)
        const wanted = padding * 2 + Math.min(control.count, 9) * Commons.Style.spacing.popupRowHeight
        above = (root.preferAbove && up >= wanted) || (down < wanted && up > down)
        room = above ? up : down
      }
      onOpened: options.positionViewAtIndex(Math.max(0, root.currentIndex), ListView.Contain)
      background: Rectangle {
        radius: Commons.Style.cornerRadius
        color: Commons.Color.popups.background
        border.color: Commons.Color.popups.border
      }
      contentItem: ListView {
        id: options
        clip: true
        model: control.delegateModel
        currentIndex: control.highlightedIndex
        highlightMoveDuration: 0
        boundsBehavior: Flickable.StopAtBounds
        Controls.ScrollBar.vertical: Controls.ScrollBar {}
      }
    }
  }
}
