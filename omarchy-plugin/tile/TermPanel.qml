pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import qs.Commons as Commons

Rectangle {
  id: root
  required property var view
  readonly property var path: view.p("term-path", [])
  readonly property bool scrolling: viewport.contentHeight > viewport.height + 1
  readonly property bool holdingScroll: bar.pressed || viewport.dragging
  implicitHeight: heading.implicitHeight + card.implicitHeight + Commons.Style.spacing.sm + Commons.Style.spacing.lg * 2
  color: Commons.Color.menu.background
  border.color: Commons.Style.normalBorderColor
  radius: Commons.Style.cornerRadius
  clip: true

  // Endpoint updates can replace a model with an equal array. Preserve the
  // reader's scroll position until they actually open another definition.
  readonly property string pathKey: JSON.stringify(path)
  onPathKeyChanged: {
    if (!viewport) return
    viewport.cancelFlick()
    viewport.contentY = 0
  }
  ColumnLayout {
    anchors.fill: parent
    anchors.margins: Commons.Style.spacing.lg
    spacing: Commons.Style.spacing.sm
    RowLayout {
      id: heading
      Layout.fillWidth: true
      spacing: Commons.Style.spacing.sm
      Item {
        Layout.fillWidth: true
        implicitHeight: Commons.Style.space(24)
        clip: true
        Row {
          x: Math.min(0, parent.width - width)
          anchors.verticalCenter: parent.verticalCenter
          spacing: Commons.Style.spacing.sm
          Repeater {
            model: root.path
            delegate: Row {
              id: crumb
              required property string modelData
              required property int index
              spacing: Commons.Style.spacing.sm
              Label { visible: crumb.index > 0; text: "›"; color: Commons.Util.alpha(Commons.Color.foreground, 0.86) }
              Label {
                text: crumb.modelData
                width: Math.min(implicitWidth, Commons.Style.space(140))
                elide: Text.ElideRight
                wrapMode: Text.NoWrap
                font.bold: crumb.index === root.path.length - 1
                color: crumb.index === root.path.length - 1 ? Commons.Color.foreground : Commons.Color.accent
                MouseArea {
                  anchors.fill: parent
                  enabled: crumb.index < root.path.length - 1
                  cursorShape: Qt.PointingHandCursor
                  onClicked: root.view.call("term-crumb", [crumb.index])
                }
              }
            }
          }
        }
      }
      ActionButton {
        visible: root.view.p("can-speak", false) && root.view.p("term-ready", false)
        implicitWidth: Commons.Style.space(24)
        implicitHeight: Commons.Style.space(24)
        iconText: "\uf028"
        label: root.view.service.tr("Read the definition aloud", [])
        onClicked: root.view.call("speak-part-clicked", [-1, root.view.p("term-definition", "")])
      }
      ActionButton {
        implicitWidth: Commons.Style.space(24)
        implicitHeight: Commons.Style.space(24)
        iconText: "\uf00d"
        label: root.view.service.tr("Close the definition", [])
        onClicked: root.view.call("term-closed")
      }
    }
    Flickable {
      id: viewport
      Layout.fillWidth: true
      Layout.fillHeight: true
      Layout.minimumHeight: 0
      clip: true
      boundsBehavior: Flickable.StopAtBounds
      flickableDirection: Flickable.VerticalFlick
      contentWidth: width
      contentHeight: card.implicitHeight
      Controls.ScrollBar.vertical: Controls.ScrollBar {
        id: bar
        policy: root.scrolling ? Controls.ScrollBar.AlwaysOn : Controls.ScrollBar.AlwaysOff
      }
      Column {
        id: card
        width: Math.max(0, viewport.width - root.view.gutter)
        spacing: Commons.Style.spacing.sm
        Label {
          width: card.width
          wrapMode: Text.Wrap
          text: root.view.p("term-definition", "") || (root.view.p("term-busy", false) ? "…" : "")
        }
        TermRows {
          width: card.width
          rows: root.view.p("term-subterms", [])
          visible: rows.length > 0 && !root.view.p("term-busy", false)
          onPicked: function(term) { root.view.call("term-opened", [term, true]) }
        }
      }
    }
  }
}
