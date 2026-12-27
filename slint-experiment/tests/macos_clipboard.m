// Exercise the production snapshot and restore helpers on a private pasteboard.
#import "../src/native/macos/clipboard.m"
#include <assert.h>
#include <stdio.h>

int main(void) {
    @autoreleasepool {
        NSPasteboard *board = [NSPasteboard pasteboardWithUniqueName];
        @try {
            [board clearContents];
            NSArray *empty = captureItems(board);
            assert(empty != nil && empty.count == 0);
            NSPasteboardItem *first = [[NSPasteboardItem alloc] init];
            NSPasteboardItem *second = [[NSPasteboardItem alloc] init];
            const unsigned char pixels[] = {0, 1, 0, 255, 7};
            NSData *image = [NSData dataWithBytes:pixels length:sizeof(pixels)];
            assert([first setData:image forType:NSPasteboardTypePNG]);
            assert([first setString:@"Подпись" forType:NSPasteboardTypeString]);
            assert([second setString:@"Item 2" forType:NSPasteboardTypeString]);
            assert(([board writeObjects:@[first, second]]));
            NSArray *saved = captureItems(board);
            assert(saved.count == 2);
            [board clearContents];
            assert([board setString:@"selection" forType:NSPasteboardTypeString]);
            NSInteger copied = board.changeCount;
            assert(restoreItems(board, saved, copied));
            NSArray<NSPasteboardItem *> *restored = board.pasteboardItems;
            assert(restored.count == 2);
            assert([[restored[0] dataForType:NSPasteboardTypePNG] isEqualToData:image]);
            assert([[restored[0] stringForType:NSPasteboardTypeString] isEqual:@"Подпись"]);
            assert([[restored[1] stringForType:NSPasteboardTypeString] isEqual:@"Item 2"]);
            // Another writer superseded the copied selection.
            assert(!restoreItems(board, empty, copied));
            assert(board.pasteboardItems.count == 2);
            assert(restoreItems(board, empty, board.changeCount));
            assert(board.pasteboardItems.count == 0);
        } @finally {
            [board releaseGlobally];
        }
        puts("Private pasteboard round-trip passed.");
    }
}
