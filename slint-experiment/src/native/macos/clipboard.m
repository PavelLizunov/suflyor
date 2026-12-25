#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#include <stddef.h>
#include <stdint.h>

int32_t suflyor_macos_clipboard_set_text(const void *bytes, size_t length) {
    if (length > 0 && bytes == NULL) {
        return 0;
    }
    // Bytes + explicit length: the C-string convenience APIs stop at the
    // first NUL byte, which would truncate a payload that embeds one.
    NSString *text = [[NSString alloc] initWithBytes:bytes
                                              length:length
                                            encoding:NSUTF8StringEncoding];
    if (text == nil) {
        return 0;
    }
    NSPasteboard *pasteboard = NSPasteboard.generalPasteboard;
    [pasteboard clearContents];
    return [pasteboard setString:text forType:NSPasteboardTypeString] ? 1 : 0;
}

size_t suflyor_macos_clipboard_read_text(void *bytes, size_t capacity) {
    NSString *text = [NSPasteboard.generalPasteboard stringForType:NSPasteboardTypeString];
    NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
    if (data == nil || data.length == 0) {
        return 0;
    }
    if (bytes != NULL && capacity >= data.length) {
        [data getBytes:bytes length:data.length];
    }
    return data.length;
}

void suflyor_macos_clipboard_clear(void) {
    [NSPasteboard.generalPasteboard clearContents];
}

int32_t suflyor_macos_copy_modifiers_released(void) {
    CGEventFlags flags = CGEventSourceFlagsState(kCGEventSourceStateCombinedSessionState);
    CGEventFlags modifiers = kCGEventFlagMaskShift | kCGEventFlagMaskAlternate |
                             kCGEventFlagMaskControl | kCGEventFlagMaskCommand;
    return (flags & modifiers) == 0 ? 1 : 0;
}

int32_t suflyor_macos_send_command_c(void) {
    if (!AXIsProcessTrusted()) {
        return 0;
    }

    // A flag on C alone is enough for AppKit menus, but winit/Slint
    // tracks modifiers through flagsChanged. Without those edges the
    // focused input receives a plain C and loses its selected text.
    CGEventRef events[] = {
        CGEventCreateKeyboardEvent(NULL, 55, true),  // Left Command
        CGEventCreateKeyboardEvent(NULL, 8, true),   // C
        CGEventCreateKeyboardEvent(NULL, 8, false),
        CGEventCreateKeyboardEvent(NULL, 55, false),
    };
    const size_t count = sizeof(events) / sizeof(events[0]);
    // Allocate the whole chord before posting anything so that a failed
    // allocation cannot leave a modifier down or send an unmodified C.
    int32_t ready = 1;
    for (size_t i = 0; i < count; ++i) {
        if (events[i] == NULL) {
            ready = 0;
        }
    }
    if (ready) {
        CGEventSetType(events[0], kCGEventFlagsChanged);
        CGEventSetType(events[3], kCGEventFlagsChanged);
        for (size_t i = 0; i < count; ++i) {
            CGEventSetFlags(events[i], i == 3 ? 0 : kCGEventFlagMaskCommand);
            CGEventPost(kCGHIDEventTap, events[i]);
        }
    }
    for (size_t i = 0; i < count; ++i) {
        if (events[i] != NULL) {
            CFRelease(events[i]);
        }
    }
    return ready;
}
