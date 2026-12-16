#import <Foundation/Foundation.h>

/// Push-to-talk: calls `handler` on the main queue when Right Option goes
/// down or up, wherever the focus is. It reads the key's state (polled
/// every 15 ms) rather than watching keystrokes, so it needs no
/// Accessibility or Input Monitoring permission.
@interface Hotkey : NSObject
- (instancetype)initWithHandler:(void (^)(BOOL down))handler;
@end
