#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>

@interface RoosterDesktop : NSObject <NSApplicationDelegate, UNUserNotificationCenterDelegate, NSMenuDelegate>
@property(strong) NSStatusItem *item;
@property(strong) NSURL *console;
@property(strong) NSMenuItem *test;
@property BOOL done;
@end

static RoosterDesktop *desktop;

@implementation RoosterDesktop
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    NSBundle *bundle = NSBundle.mainBundle;
    BOOL sandbox = [bundle.bundleIdentifier hasSuffix:@".sandbox"];
    NSURL *url = [bundle URLForResource:@"Tray" withExtension:@"svg"];
    NSImage *logo = url ? [[NSImage alloc] initWithContentsOfURL:url] : nil;
    self.item = [NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength];
    NSStatusBarButton *button = self.item.button;
    button.toolTip = bundle.infoDictionary[@"CFBundleDisplayName"] ?: @"Rooster";
    button.accessibilityLabel = button.toolTip;
    if (logo.isValid) {
        logo.size = NSMakeSize(18, 18);
        logo.template = NO;
        button.image = logo;
        button.imagePosition = sandbox ? NSImageLeft : NSImageOnly;
        if (sandbox) button.title = @"测试";
    } else {
        button.title = sandbox ? @"🐓 测试" : @"🐓";
    }
    NSMenu *menu = [NSMenu new];
    [menu addItemWithTitle:@"打开控制台" action:@selector(openConsole:) keyEquivalent:@""].target = self;
    [menu addItemWithTitle:[@"监听 " stringByAppendingString:self.console.absoluteString]
                    action:nil keyEquivalent:@""];
    [menu addItem:NSMenuItem.separatorItem];
    self.test = [menu addItemWithTitle:@"发送测试通知" action:@selector(testNotice:) keyEquivalent:@""];
    self.test.target = self;
    [menu addItem:NSMenuItem.separatorItem];
    [menu addItemWithTitle:[@"退出 " stringByAppendingString:self.item.button.toolTip] action:@selector(terminate:) keyEquivalent:@"q"];
    menu.delegate = self;
    self.item.menu = menu;
    [self refreshAuthorization];
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    [self openConsole:nil];
    return NO;
}
- (void)openConsole:(id)sender {
    [NSWorkspace.sharedWorkspace openURL:self.console];
}
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
    if (self.done) return NSTerminateNow;
    raise(SIGTERM);
    return NSTerminateCancel;
}
- (void)openNotificationSettings:(id)sender {
    NSString *url = [@"x-apple.systempreferences:com.apple.Notifications-Settings.extension?id="
                     stringByAppendingString:NSBundle.mainBundle.bundleIdentifier];
    if (![NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:url]]) {
        [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:@"x-apple.systempreferences:com.apple.preference.notifications"]];
    }
}
- (void)showDenied:(BOOL)denied {
    self.test.title = denied ? @"通知已关闭 · 打开系统设置…" : @"发送测试通知";
    self.test.action = denied ? @selector(openNotificationSettings:) : @selector(testNotice:);
}
- (void)refreshAuthorization {
    [UNUserNotificationCenter.currentNotificationCenter getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        dispatch_async(dispatch_get_main_queue(), ^{
            [self showDenied:settings.authorizationStatus == UNAuthorizationStatusDenied];
        });
    }];
}
- (void)menuNeedsUpdate:(NSMenu *)menu {
    [self refreshAuthorization];
}
- (void)notificationError:(NSError *)error {
    NSLog(@"Rooster notification error: %@",error);
    dispatch_async(dispatch_get_main_queue(), ^{
        if ([error.domain isEqualToString:UNErrorDomain] && error.code == UNErrorCodeNotificationsNotAllowed) {
            [self showDenied:YES];
        } else {
            self.test.title = [NSString stringWithFormat:@"通知错误 %ld · 重试",(long)error.code];
        }
    });
}
- (void)sendTitle:(NSString *)title body:(NSString *)body identifier:(NSString *)identifier {
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        if (settings.authorizationStatus == UNAuthorizationStatusDenied) {
            dispatch_async(dispatch_get_main_queue(), ^{ [self showDenied:YES]; });
            return;
        }
        void (^deliver)(BOOL, NSError *) = ^(BOOL allowed, NSError *error) {
            if (error) {
                [self notificationError:error];
                return;
            }
            if (!allowed) {
                dispatch_async(dispatch_get_main_queue(), ^{ [self showDenied:YES]; });
                return;
            }
            UNMutableNotificationContent *content = [UNMutableNotificationContent new];
            content.title = title;
            content.body = body;
            UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:identifier content:content trigger:nil];
            [center addNotificationRequest:request withCompletionHandler:^(NSError *failure) {
                if (failure) [self notificationError:failure];
                else dispatch_async(dispatch_get_main_queue(), ^{ [self showDenied:NO]; });
            }];
        };
        if (settings.authorizationStatus == UNAuthorizationStatusNotDetermined) {
            [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert completionHandler:deliver];
        } else {
            deliver(YES,nil);
        }
    }];
}
- (void)testNotice:(id)sender {
    [self sendTitle:@"Rooster 已就绪" body:@"点击打开本地任务控制台。" identifier:@"test"];
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completion {
    completion(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList);
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
 didReceiveNotificationResponse:(UNNotificationResponse *)response
         withCompletionHandler:(void (^)(void))completion {
    dispatch_async(dispatch_get_main_queue(), ^{
        if ([response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier])
            [self openConsole:nil];
        completion();
    });
}
@end

void desktop_init(unsigned short port) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        desktop = [RoosterDesktop new];
        desktop.console = [NSURL URLWithString:[NSString stringWithFormat:@"http://127.0.0.1:%hu/",port]];
        NSApp.delegate = desktop;
        UNUserNotificationCenter.currentNotificationCenter.delegate = desktop;
    }
}
void desktop_run(void) {
    @autoreleasepool { [NSApp run]; }
}
void desktop_end(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        desktop.done = YES;
        [NSApp stop:nil];
        [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint
          modifierFlags:0 timestamp:0 windowNumber:0 context:nil subtype:0 data1:0 data2:0] atStart:NO];
    });
}
void desktop_failure(const char *key, const char *name, const char *reason) {
    @autoreleasepool {
        NSString *identifier = [NSString stringWithUTF8String:key];
        NSString *title = [NSString stringWithFormat:@"%@ · %@",[NSString stringWithUTF8String:name],[NSString stringWithUTF8String:reason]];
        dispatch_async(dispatch_get_main_queue(), ^{
            [desktop sendTitle:title body:@"点击打开控制台查看运行日志。" identifier:identifier];
        });
    }
}
