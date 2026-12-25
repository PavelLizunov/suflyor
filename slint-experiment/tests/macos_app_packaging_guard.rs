#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

const ENTITLEMENTS: &str = include_str!("../macos/entitlements.plist");

#[test]
fn entitlements_grant_microphone_access() {
    assert!(
        ENTITLEMENTS.contains("<key>com.apple.security.device.audio-input</key>"),
        "entitlements must declare the audio-input device right"
    );
    assert!(
        ENTITLEMENTS.contains("<true/>"),
        "the audio-input entitlement must be enabled"
    );
}
