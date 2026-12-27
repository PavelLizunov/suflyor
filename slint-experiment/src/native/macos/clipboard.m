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

// Keep detached copies. An NSPasteboardItem obtained directly from the board
// becomes invalid when the source application replaces the selection.
static NSArray<NSPasteboardItem *> *captureItems(NSPasteboard *board) {
    NSArray<NSPasteboardItem *> *source = board.pasteboardItems;
    if (source == nil && board.types.count != 0) {
        return nil;
    }
    NSMutableArray *copies = [NSMutableArray array];
    NSUInteger remaining = 64 * 1024 * 1024;
    for (NSPasteboardItem *item in source) {
        NSPasteboardItem *copy = [[NSPasteboardItem alloc] init];
        if (item.types.count == 0) {
            return nil;
        }
        for (NSPasteboardType type in item.types) {
            NSData *data = [item dataForType:type];
            if (data == nil || data.length > remaining || ![copy setData:data forType:type]) {
                return nil;
            }
            remaining -= data.length;
        }
        [copies addObject:copy];
    }
    return copies;
}

static bool restoreItems(NSPasteboard *board, NSArray *items, NSInteger expected) {
    if (board.changeCount != expected) {
        return false;
    }
    [board clearContents];
    return items.count == 0 || [board writeObjects:items];
}

void *suflyor_macos_clipboard_snapshot(intptr_t *count, int32_t *pid) {
    NSPasteboard *board = NSPasteboard.generalPasteboard;
    *count = board.changeCount;
    *pid = NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
    NSArray *items = captureItems(board);
    if (board.changeCount != *count || *pid <= 0) {
        return NULL;
    }
    return (__bridge_retained void *)items;
}

intptr_t suflyor_macos_clipboard_count(void) {
    return NSPasteboard.generalPasteboard.changeCount;
}

bool suflyor_macos_clipboard_restore(void *snapshot, intptr_t expected, int32_t pid) {
    return NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier == pid &&
           restoreItems(NSPasteboard.generalPasteboard, (__bridge NSArray *)snapshot, expected);
}

void suflyor_macos_clipboard_release(void *snapshot) {
    (void)CFBridgingRelease(snapshot);
}
