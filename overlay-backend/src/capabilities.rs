//! Platform-neutral capability states.
//!
//! Variants are stable machine codes. Native backends map OS states onto them;
//! diagnostics and UI attach sanitised details or translated copy separately.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityState {
    Available,
    NeedsPermission(PermissionKind),
    Denied(PermissionKind),
    RestartRequired(PermissionKind),
    Unsupported(CapabilityReason),
    Degraded(CapabilityReason),
    Unavailable(CapabilityReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    Microphone,
    SystemAudioCapture,
    ScreenRecording,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityReason {
    NotSupportedOnPlatform,
    DeviceUnavailable,
    DeviceBusy,
    ComponentUnavailable,
    RequirementsNotMet,
    RuntimeFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformFeature {
    Microphone,
    SystemAudio,
    ScreenCapture,
    ExternalStealth,
    GigaamGpu,
    HermesInstaller,
    SelfReplacingUpdater,
}

/// Query platform capabilities for macOS vs Windows.
#[must_use]
pub fn platform_capability(feature: PlatformFeature) -> CapabilityState {
    #[cfg(target_os = "macos")]
    match feature {
        PlatformFeature::ExternalStealth
        | PlatformFeature::GigaamGpu
        | PlatformFeature::HermesInstaller
        | PlatformFeature::SelfReplacingUpdater => {
            CapabilityState::Unsupported(CapabilityReason::NotSupportedOnPlatform)
        }
        PlatformFeature::Microphone
        | PlatformFeature::SystemAudio
        | PlatformFeature::ScreenCapture => CapabilityState::Available,
    }

    #[cfg(target_os = "linux")]
    match feature {
        PlatformFeature::Microphone
        | PlatformFeature::SystemAudio
        | PlatformFeature::ScreenCapture
        | PlatformFeature::ExternalStealth => CapabilityState::Available,
        _ => CapabilityState::Unsupported(CapabilityReason::NotSupportedOnPlatform),
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = feature;
        CapabilityState::Unsupported(CapabilityReason::NotSupportedOnPlatform)
    }

    #[cfg(windows)]
    match feature {
        PlatformFeature::Microphone
        | PlatformFeature::SystemAudio
        | PlatformFeature::ScreenCapture
        | PlatformFeature::ExternalStealth
        | PlatformFeature::GigaamGpu
        | PlatformFeature::HermesInstaller
        | PlatformFeature::SelfReplacingUpdater => CapabilityState::Available,
    }
}
