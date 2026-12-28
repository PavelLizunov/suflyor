import QtQuick

// Mirrors ShortcutText.actions. The host determines which rows are available.
QtObject {
  property var service: null
  readonly property var names: [
    "Ask AI now",
    "Ask the cloud model once",
    "Ask again with the latest context",
    "Create a tile from the last phrase",
    "Ask AI about a screen region",
    "Translate a screen region",
    "Recognize screen text and read it aloud",
    "Read the selected text aloud",
    "Read a screen region aloud",
    "Pause or resume reading",
    "Open or close knowledge base search",
    "Open or close help",
    "Open or close the session archive",
    "Hold to record a microphone question; release to send it to AI",
    "Hold to record system audio; release to send it to AI",
    "Show the panel",
    "Pause or resume the current session"
  ]
  function label(index) {
    return service && names[index] ? service.tr(names[index], []) : ""
  }
}
