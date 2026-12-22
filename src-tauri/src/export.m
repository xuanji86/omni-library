#import <UIKit/UIKit.h>
#import <objc/runtime.h>

typedef void (*Completion)(void *, int);

@interface OmniExport : NSObject <UIDocumentPickerDelegate>
@property(nonatomic) Completion completion;
@property(nonatomic) void *context;
@end

@implementation OmniExport
- (void)finish:(int)result {
    if (!_completion) return;
    Completion done = _completion;
    _completion = NULL;
    done(_context, result);
}
- (void)documentPicker:(UIDocumentPickerViewController *)picker didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
    [self finish:urls.count ? 1 : 0];
}
- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)picker {
    [self finish:0];
}
- (void)dealloc {
    [self finish:-1];
}
@end

// Called on the WebView's UI thread. Keep the weak delegate alive until UIKit
// finishes copying the completed file, including an interactive dismissal.
void omni_export(void *controller, const char *path, void *context, Completion done) {
    UIViewController *owner = (__bridge UIViewController *)controller;
    if (!owner.view.window || owner.presentedViewController) {
        done(context, -1);
        return;
    }
    NSURL *source = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
    UIDocumentPickerViewController *picker =
        [[UIDocumentPickerViewController alloc] initForExportingURLs:@[source] asCopy:YES];
    OmniExport *delegate = [OmniExport new];
    delegate.context = context;
    delegate.completion = done;
    picker.delegate = delegate;
    objc_setAssociatedObject(picker, @selector(finish:), delegate, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    [owner presentViewController:picker animated:YES completion:nil];
}
