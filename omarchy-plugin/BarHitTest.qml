import QtQuick

// The original Quattro shell has no Util.itemContainsPoint. Use Qt Quick's
// own containment rules in both shells, including clipped drawer contents.
QtObject {
  function targetAt(bar, host, x, y) {
    if (!bar || !bar.clickTargets || !host || !host.contentItem || !host.screen) return null
    // The dismissal surface covers a screen, while click targets belong to the bar.
    const px = bar.position === "right" ? x - (host.screen.width - host.width) : x
    const py = bar.position === "bottom" ? y - (host.screen.height - host.height) : y
    const targets = bar.clickTargets
    for (let i = targets.length - 1; i >= 0; --i) {
      const target = targets[i]
      if (!target || typeof target.triggerPress !== "function" || !target.mapFromItem) continue
      if (bar.targetBelongsToWindow && !bar.targetBelongsToWindow(target, host)) continue
      if (containsPoint(target, host.contentItem, px, py)) return target
    }
    return null
  }

  function containsPoint(target, source, x, y) {
    for (let item = target; item; item = item.parent) {
      if (!item.visible || !item.enabled || item.opacity === 0) return false
      if ((item === target || item.clip) && !item.contains(item.mapFromItem(source, x, y))) return false
    }
    return true
  }
}
