#import "Hotkey.h"
#import <CoreGraphics/CoreGraphics.h>

/// kVK_RightOption (Carbon's HIToolbox/Events.h).
static const CGKeyCode RightOption = 0x3D;

@implementation Hotkey {
    dispatch_source_t timer;
    BOOL down;
}
- (instancetype)initWithHandler:(void (^)(BOOL))handler {
    if (!(self = [super init])) return nil;
    timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
    dispatch_source_set_timer(timer, DISPATCH_TIME_NOW, 15 * NSEC_PER_MSEC, 5 * NSEC_PER_MSEC);
    __weak Hotkey *owner = self;
    dispatch_source_set_event_handler(timer, ^{
        Hotkey *me = owner; if (!me) return;
        BOOL now = CGEventSourceKeyState(kCGEventSourceStateHIDSystemState, RightOption);
        if (now == me->down) return;
        me->down = now;
        handler(now);
    });
    dispatch_resume(timer);
    return self;
}
- (void)dealloc { dispatch_source_cancel(timer); }
@end
