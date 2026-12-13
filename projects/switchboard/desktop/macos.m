#import <Cocoa/Cocoa.h>
#import <UserNotifications/UserNotifications.h>
#import <WebKit/WebKit.h>
#include <stdio.h>
#include <string.h>

#import "alerts.h"

static NSString *const NotificationsEnabledKey = @"NotificationsEnabled";
static NSString *const NotificationSessionKey = @"session";

static NSString *authorizationStatusName(UNAuthorizationStatus status) {
  switch (status) {
    case UNAuthorizationStatusNotDetermined:
      return @"not determined";
    case UNAuthorizationStatusDenied:
      return @"denied";
    case UNAuthorizationStatusAuthorized:
      return @"authorized";
    case UNAuthorizationStatusProvisional:
      return @"provisional";
    default:
      return [NSString stringWithFormat:@"unknown (%ld)", (long)status];
  }
}

static NSString *resolveStateDir(NSString *overrideDir) {
  if (overrideDir.length > 0) return overrideDir;
  NSDictionary *env = NSProcessInfo.processInfo.environment;
  NSString *explicitDir = env[@"SWITCHBOARD_STATE_DIR"];
  if (explicitDir.length > 0) return explicitDir;
  NSString *xdg = env[@"XDG_STATE_HOME"];
  if (xdg.length > 0 && [xdg hasPrefix:@"/"]) {
    return [xdg stringByAppendingPathComponent:@"switchboard"];
  }
  return [[NSHomeDirectory() stringByAppendingPathComponent:@".local/state"]
      stringByAppendingPathComponent:@"switchboard"];
}

static NSUInteger resolvePort(NSString *stateDir, NSUInteger explicitPort) {
  if (explicitPort > 0) return explicitPort;
  NSString *infoPath = [stateDir stringByAppendingPathComponent:@"daemon.json"];
  NSData *data = [NSData dataWithContentsOfFile:infoPath];
  if (data) {
    id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if ([parsed isKindOfClass:[NSDictionary class]]) {
      NSNumber *p = parsed[@"port"];
      if ([p isKindOfClass:[NSNumber class]] && p.unsignedIntegerValue > 0) {
        return p.unsignedIntegerValue;
      }
    }
  }
  return 8788;
}

static NSString *readToken(NSString *stateDir) {
  NSString *tokenPath = [stateDir stringByAppendingPathComponent:@"token"];
  NSString *raw = [NSString stringWithContentsOfFile:tokenPath
                                            encoding:NSUTF8StringEncoding
                                               error:nil];
  if (!raw) return nil;
  NSString *trimmed = [raw stringByTrimmingCharactersInSet:
                               [NSCharacterSet whitespaceAndNewlineCharacterSet]];
  return trimmed.length > 0 ? trimmed : nil;
}

@interface SwitchboardAppDelegate
    : NSObject <NSApplicationDelegate, WKNavigationDelegate, UNUserNotificationCenterDelegate>
@property(nonatomic, copy) NSString *stateDir;
@property(nonatomic, assign) NSUInteger explicitPort;
@property(nonatomic, strong) NSWindow *window;
@property(nonatomic, strong) WKWebView *webView;
@property(nonatomic, strong) NSStatusItem *statusItem;
@property(nonatomic, strong) NSMenuItem *notificationsItem;
@property(nonatomic, strong) NSTimer *pollTimer;
/// The window does not show the dashboard signed in: the daemon did not
/// answer, or there was no token yet. The poll loads it again once it can.
@property(nonatomic, assign) BOOL awaitingDaemon;
/// The page's hash for the session a clicked notification asked for, kept
/// until the dashboard shows it: the daemon may be down when the click
/// arrives, or the load may be replaced before it finishes.
@property(nonatomic, copy) NSString *requestedFragment;
@property(nonatomic, assign) SBAlertMark alertMark;
/// The malformed alerts last logged, so each change is logged once.
@property(nonatomic, copy) NSString *loggedSkippedAlerts;
@property(nonatomic, assign) UNAuthorizationStatus notificationStatus;
@property(nonatomic, assign) BOOL notificationStatusRead;
@property(nonatomic, strong) NSMenuItem *notificationSettingsItem;
/// Keeps App Nap from throttling the poll while the window is hidden: the
/// poll is what posts notifications.
@property(nonatomic, strong) id<NSObject> pollActivity;
@end

@implementation SwitchboardAppDelegate

/// The dashboard, deep-linked to `requestedFragment` when there is one.
- (NSURL *)dashboardURL {
  NSUInteger port = resolvePort(self.stateDir, self.explicitPort);
  NSString *fragment =
      self.requestedFragment ? [@"#" stringByAppendingString:self.requestedFragment] : @"";
  NSString *urlStr = [NSString
      stringWithFormat:@"http://switchboard.localhost:%lu/%@", (unsigned long)port, fragment];
  return [NSURL URLWithString:urlStr];
}

- (BOOL)isDashboardURL:(NSURL *)url {
  return url && [url.host.lowercaseString isEqualToString:@"switchboard.localhost"] &&
         url.port.unsignedIntegerValue == resolvePort(self.stateDir, self.explicitPort);
}

- (void)loadDashboardWithCookie {
  NSUInteger port = resolvePort(self.stateDir, self.explicitPort);
  NSString *token = readToken(self.stateDir);
  if (!token) {
    self.awaitingDaemon = YES;
    [self showDashboard];
    return;
  }
  self.awaitingDaemon = NO;
  NSString *cookieName = [NSString stringWithFormat:@"switchboard-%lu", (unsigned long)port];
  NSHTTPCookie *cookie = [NSHTTPCookie cookieWithProperties:@{
    NSHTTPCookieName : cookieName,
    NSHTTPCookieValue : token,
    NSHTTPCookieDomain : @"switchboard.localhost",
    NSHTTPCookiePath : @"/",
    NSHTTPCookieMaximumAge : @"31536000",
  }];
  WKHTTPCookieStore *store = self.webView.configuration.websiteDataStore.httpCookieStore;
  if (cookie && store) {
    [store setCookie:cookie
        completionHandler:^{
          dispatch_async(dispatch_get_main_queue(), ^{
            [self showDashboard];
          });
        }];
  } else {
    [self showDashboard];
  }
}

/// Opens `requestedFragment` when there is one, read now rather than when the
/// load was asked for, since a click may have come in since. Otherwise
/// reloads the dashboard in place, keeping the page's own hash.
- (void)showDashboard {
  NSString *fragment = self.requestedFragment;
  BOOL onDashboard = [self isDashboardURL:self.webView.URL];
  if (fragment && onDashboard && !self.webView.isLoading) {
    // The loaded page follows its hash; a load would cost it its state. A
    // hash change is a same-document navigation, which reports no finish.
    [self.webView callAsyncJavaScript:@"location.hash = hash"
                            arguments:@{@"hash" : fragment}
                              inFrame:nil
                       inContentWorld:WKContentWorld.defaultClientWorld
                    completionHandler:^(id result, NSError *error) {
                      (void)result;
                      if (error) {
                        NSLog(@"could not open %@ in the page: %@", fragment, error);
                      } else if ([self.requestedFragment isEqualToString:fragment]) {
                        self.requestedFragment = nil;
                      }
                    }];
  } else if (fragment) {
    // A load still running would otherwise finish after this one starts.
    [self.webView stopLoading];
    [self.webView loadRequest:[NSURLRequest requestWithURL:[self dashboardURL]]];
  } else if (onDashboard) {
    [self.webView reload];
  } else {
    [self.webView loadRequest:[NSURLRequest requestWithURL:[self dashboardURL]]];
  }
}

- (void)buildMenu {
  NSMenu *menubar = [[NSMenu alloc] init];
  NSMenuItem *appItem = [[NSMenuItem alloc] init];
  [menubar addItem:appItem];

  NSMenu *appMenu = [[NSMenu alloc] initWithTitle:@"Switchboard"];
  [appMenu addItemWithTitle:@"Reload Dashboard"
                     action:@selector(reloadPage:)
              keyEquivalent:@"r"];
  self.notificationsItem = [appMenu addItemWithTitle:@"Notifications"
                                              action:@selector(toggleNotifications:)
                                       keyEquivalent:@""];
  self.notificationsItem.target = self;
  self.notificationSettingsItem = [appMenu addItemWithTitle:@"Open Notification Settings…"
                                                     action:@selector(openNotificationSettings:)
                                              keyEquivalent:@""];
  self.notificationSettingsItem.target = self;
  [self updateNotificationsMenu];
  [appMenu addItem:[NSMenuItem separatorItem]];
  [appMenu addItemWithTitle:@"Hide Switchboard"
                     action:@selector(hide:)
              keyEquivalent:@"h"];
  [appMenu addItemWithTitle:@"Close Window"
                     action:@selector(performClose:)
              keyEquivalent:@"w"];
  [appMenu addItem:[NSMenuItem separatorItem]];
  [appMenu addItemWithTitle:@"Quit Switchboard"
                     action:@selector(terminate:)
              keyEquivalent:@"q"];
  appItem.submenu = appMenu;

  // Standard Edit menu so Cmd+C, Cmd+V, Cmd+X, Cmd+A, Cmd+Z work inside WKWebView.
  NSMenuItem *editItem = [[NSMenuItem alloc] init];
  [menubar addItem:editItem];
  NSMenu *editMenu = [[NSMenu alloc] initWithTitle:@"Edit"];
  [editMenu addItemWithTitle:@"Undo" action:NSSelectorFromString(@"undo:") keyEquivalent:@"z"];
  [editMenu addItemWithTitle:@"Redo" action:NSSelectorFromString(@"redo:") keyEquivalent:@"Z"];
  [editMenu addItem:[NSMenuItem separatorItem]];
  [editMenu addItemWithTitle:@"Cut" action:@selector(cut:) keyEquivalent:@"x"];
  [editMenu addItemWithTitle:@"Copy" action:@selector(copy:) keyEquivalent:@"c"];
  [editMenu addItemWithTitle:@"Paste" action:@selector(paste:) keyEquivalent:@"v"];
  [editMenu addItemWithTitle:@"Select All" action:@selector(selectAll:) keyEquivalent:@"a"];
  editItem.submenu = editMenu;

  NSMenuItem *windowItem = [[NSMenuItem alloc] init];
  [menubar addItem:windowItem];
  NSMenu *windowMenu = [[NSMenu alloc] initWithTitle:@"Window"];
  [windowMenu addItemWithTitle:@"Minimize"
                        action:@selector(performMiniaturize:)
                 keyEquivalent:@"m"];
  [windowMenu addItemWithTitle:@"Zoom"
                        action:@selector(performZoom:)
                 keyEquivalent:@""];
  [windowMenu addItem:[NSMenuItem separatorItem]];
  [windowMenu addItemWithTitle:@"Bring All to Front"
                        action:@selector(arrangeInFront:)
                 keyEquivalent:@""];
  windowItem.submenu = windowMenu;

  NSApp.mainMenu = menubar;
  NSApp.windowsMenu = windowMenu;
}

- (void)buildStatusItem {
  self.statusItem = [[NSStatusBar systemStatusBar]
      statusItemWithLength:NSVariableStatusItemLength];
  self.statusItem.button.title = @"SB";
  self.statusItem.button.target = self;
  self.statusItem.button.action = @selector(toggleWindow:);
}

- (void)toggleWindow:(id)sender {
  (void)sender;
  if (self.window.isVisible && NSApp.isActive) {
    [self.window orderOut:nil];
  } else {
    [NSApp activateIgnoringOtherApps:YES];
    [self.window makeKeyAndOrderFront:nil];
  }
}

- (void)reloadPage:(id)sender {
  (void)sender;
  [self loadDashboardWithCookie];
}

- (void)toggleNotifications:(id)sender {
  (void)sender;
  BOOL enabled = ![NSUserDefaults.standardUserDefaults boolForKey:NotificationsEnabledKey];
  [NSUserDefaults.standardUserDefaults setBool:enabled forKey:NotificationsEnabledKey];
  [self updateNotificationsMenu];
  if (enabled) [self requestNotificationAuthorization];
}

- (void)openNotificationSettings:(id)sender {
  (void)sender;
  NSString *url = [@"x-apple.systempreferences:com.apple.Notifications-Settings.extension?id="
      stringByAppendingString:NSBundle.mainBundle.bundleIdentifier ?: @""];
  [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:url]];
}

/// The item says when System Settings blocks what the user turned on here,
/// and only then offers the way to unblock it.
- (void)updateNotificationsMenu {
  BOOL enabled = [NSUserDefaults.standardUserDefaults boolForKey:NotificationsEnabledKey];
  BOOL blocked = enabled && self.notificationStatus == UNAuthorizationStatusDenied;
  self.notificationsItem.state = enabled ? NSControlStateValueOn : NSControlStateValueOff;
  self.notificationsItem.title =
      blocked ? @"Notifications (blocked in System Settings)" : @"Notifications";
  self.notificationSettingsItem.hidden = !blocked;
}

/// The system asks the user only the first time; later calls report the
/// standing decision, which the log then shows.
- (void)requestNotificationAuthorization {
  [UNUserNotificationCenter.currentNotificationCenter
      requestAuthorizationWithOptions:UNAuthorizationOptionAlert | UNAuthorizationOptionSound
                    completionHandler:^(BOOL granted, NSError *error) {
                      if (error) {
                        NSLog(@"notification authorization failed: %@", error);
                      } else {
                        NSLog(@"notification authorization %@", granted ? @"granted" : @"denied");
                      }
                      [self refreshNotificationStatus];
                    }];
}

/// Reads the authorization again: the user can change it in System Settings
/// at any moment.
- (void)refreshNotificationStatus {
  [UNUserNotificationCenter.currentNotificationCenter
      getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        dispatch_async(dispatch_get_main_queue(), ^{
          [self noteNotificationStatus:settings.authorizationStatus];
        });
      }];
}

- (void)noteNotificationStatus:(UNAuthorizationStatus)status {
  if (!self.notificationStatusRead || status != self.notificationStatus) {
    NSLog(@"notification authorization is %@", authorizationStatusName(status));
    self.notificationStatus = status;
    self.notificationStatusRead = YES;
  }
  [self updateNotificationsMenu];
}

/// Without authorization the menu-bar count is all the user gets.
- (void)postAlerts:(NSArray<NSDictionary *> *)alerts {
  UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
  [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
    UNAuthorizationStatus status = settings.authorizationStatus;
    dispatch_async(dispatch_get_main_queue(), ^{
      [self noteNotificationStatus:status];
    });
    if (status != UNAuthorizationStatusAuthorized && status != UNAuthorizationStatusProvisional) {
      NSLog(@"notifications not authorized (%@); %lu not posted", authorizationStatusName(status),
            (unsigned long)alerts.count);
      return;
    }
    for (NSDictionary *alert in alerts) {
      NSString *key = alert[@"key"];
      NSString *session = alert[@"session"];
      UNMutableNotificationContent *content = [[UNMutableNotificationContent alloc] init];
      content.title = alert[@"title"];
      content.body = SBAlertDetail(alert);
      content.sound = UNNotificationSound.defaultSound;
      content.threadIdentifier = session;
      content.userInfo = @{NotificationSessionKey : session};
      UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:key
                                                                            content:content
                                                                            trigger:nil];
      [center addNotificationRequest:request
               withCompletionHandler:^(NSError *error) {
                 if (error) {
                   NSLog(@"notification %@ failed: %@", key, error);
                 } else {
                   NSLog(@"notification %@ posted for session %@", key, session);
                 }
               }];
    }
  }];
}

/// Logs malformed alerts when they change, not on every poll.
- (void)noteSkippedAlerts:(NSUInteger)skipped first:(id)first {
  NSString *summary = nil;
  if (skipped > 0) {
    // `first` came out of the JSON parser, so it serializes back.
    NSData *json = [NSJSONSerialization dataWithJSONObject:first
                                                   options:NSJSONWritingFragmentsAllowed
                                                     error:nil];
    summary = [NSString
        stringWithFormat:@"%lu, first %@", (unsigned long)skipped,
                         [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding]];
  }
  if (summary == self.loggedSkippedAlerts || [summary isEqualToString:self.loggedSkippedAlerts]) {
    return;
  }
  self.loggedSkippedAlerts = summary;
  if (summary) NSLog(@"skipped malformed alerts: %@", summary);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
  (void)center;
  NSString *session = notification.request.content.userInfo[NotificationSessionKey];
  NSString *fragment = [session isKindOfClass:[NSString class]] ? SBSessionFragment(session) : nil;
  dispatch_async(dispatch_get_main_queue(), ^{
    BOOL showing = NSApp.isActive && self.window.isKeyWindow && fragment &&
                   [self isDashboardURL:self.webView.URL] &&
                   [self.webView.URL.fragment isEqualToString:fragment];
    completionHandler(showing ? UNNotificationPresentationOptionNone
                              : UNNotificationPresentationOptionBanner |
                                    UNNotificationPresentationOptionList |
                                    UNNotificationPresentationOptionSound);
  });
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completionHandler {
  (void)center;
  NSString *session = response.notification.request.content.userInfo[NotificationSessionKey];
  NSString *fragment = [session isKindOfClass:[NSString class]] ? SBSessionFragment(session) : nil;
  dispatch_async(dispatch_get_main_queue(), ^{
    self.requestedFragment = fragment;
    [NSApp activateIgnoringOtherApps:YES];
    [self.window makeKeyAndOrderFront:nil];
    [self loadDashboardWithCookie];
    completionHandler();
  });
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
  (void)navigation;
  // Only the load that reached the session settles the request: a load it
  // replaced can finish too.
  if (self.requestedFragment && [self isDashboardURL:webView.URL] &&
      [webView.URL.fragment isEqualToString:self.requestedFragment]) {
    self.requestedFragment = nil;
  }
}

- (void)applicationDidBecomeActive:(NSNotification *)notification {
  (void)notification;
  [self refreshNotificationStatus];
}

- (void)lostDaemon {
  self.awaitingDaemon = YES;
  self.statusItem.button.title = @"SB";
}

/// Says why the window is empty, where it used to stay white: the daemon is
/// not up yet, or launchd is restarting it.
- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
  (void)navigation;
  // A load that a newer one replaced did not fail.
  if ([error.domain isEqualToString:NSURLErrorDomain] && error.code == NSURLErrorCancelled) return;
  self.awaitingDaemon = YES;
  NSString *why = error.localizedDescription ?: @"";
  why = [why stringByReplacingOccurrencesOfString:@"&" withString:@"&amp;"];
  why = [why stringByReplacingOccurrencesOfString:@"<" withString:@"&lt;"];
  NSString *page = [NSString
      stringWithFormat:
          @"<!doctype html><meta charset=\"utf-8\">"
           "<meta name=\"color-scheme\" content=\"light dark\">"
           "<title>Switchboard</title>"
           "<style>"
           ":root{color-scheme:light dark;--bg:#f3f4f6;--fg:#18181b;--muted:#686b76;"
           "--btn:#ffffff;--border:#d8dae2;--accent:#2563eb;}"
           "@media(prefers-color-scheme:dark){:root{--bg:#111216;--fg:#ededf2;"
           "--muted:#9497a4;--btn:#21232b;--border:#2a2c35;--accent:#7aa2ff;}}"
           "body{margin:3em;background:var(--bg);color:var(--fg);"
           "font:15px/1.5 -apple-system,BlinkMacSystemFont,sans-serif;}"
           "h2{margin:0 0 0.5em;font-size:18px;}"
           "p{margin:0.5em 0;color:var(--muted);}"
           ".actions{margin-top:1.25em;display:flex;align-items:center;gap:12px;}"
           ".btn{display:inline-block;padding:6px 14px;border-radius:6px;"
           "border:1px solid var(--border);background:var(--btn);color:var(--fg);"
           "text-decoration:none;font-size:13px;font-weight:600;}"
           ".btn:hover{border-color:var(--accent);}"
           ".btn:focus-visible{outline:2px solid var(--accent);outline-offset:1px;}"
           "kbd{font:600 12px ui-monospace,SFMono-Regular,Menlo,monospace;"
           "padding:1px 5px;border-radius:4px;border:1px solid var(--border);"
           "background:var(--btn);color:var(--fg);}"
           "</style>"
           "<body><h2>Switchboard is not answering</h2>"
           "<p>Port %lu: %@</p>"
           "<p>The dashboard loads by itself once the daemon is up.</p>"
           "<div class=\"actions\"><a class=\"btn\" href=\"about:retry\">Retry</a>"
           "<span>or press <kbd>&#8984;R</kbd></span></div></body>",
          (unsigned long)resolvePort(self.stateDir, self.explicitPort), why];
  [webView loadHTMLString:page baseURL:nil];
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
  [self webView:webView didFailProvisionalNavigation:navigation withError:error];
}

- (void)pollGraph {
  NSString *token = readToken(self.stateDir);
  if (!token) {
    [self lostDaemon];
    return;
  }
  NSUInteger port = resolvePort(self.stateDir, self.explicitPort);
  NSURL *url = [NSURL
      URLWithString:[NSString stringWithFormat:@"http://127.0.0.1:%lu/api/graph",
                                               (unsigned long)port]];
  NSMutableURLRequest *req = [NSMutableURLRequest requestWithURL:url];
  [req setValue:[NSString stringWithFormat:@"switchboard.localhost:%lu", (unsigned long)port]
      forHTTPHeaderField:@"Host"];
  [req setValue:[NSString stringWithFormat:@"Bearer %@", token]
      forHTTPHeaderField:@"Authorization"];
  req.timeoutInterval = 3.0;

  NSURLSessionDataTask *task = [NSURLSession.sharedSession
      dataTaskWithRequest:req
        completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {
          if (error || !data || ![response isKindOfClass:[NSHTTPURLResponse class]] ||
              ((NSHTTPURLResponse *)response).statusCode != 200) {
            dispatch_async(dispatch_get_main_queue(), ^{
              [self lostDaemon];
            });
            return;
          }
          id json = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
          if (![json isKindOfClass:[NSDictionary class]]) {
            dispatch_async(dispatch_get_main_queue(), ^{
              [self lostDaemon];
            });
            return;
          }
          NSUInteger skipped;
          id firstSkipped;
          NSArray<NSDictionary *> *alerts = SBReadAlerts(json, &skipped, &firstSkipped);
          NSUInteger sessionsNeedingYou = SBSessionsNeedingYou(json, alerts);
          double generatedAt = SBGeneratedAt(json);
          dispatch_async(dispatch_get_main_queue(), ^{
            self.statusItem.button.title =
                sessionsNeedingYou > 0
                    ? [NSString stringWithFormat:@"SB · %lu", (unsigned long)sessionsNeedingYou]
                    : @"SB";
            [self noteSkippedAlerts:skipped first:firstSkipped];
            SBAlertMark mark = self.alertMark;
            NSArray<NSDictionary *> *fresh = SBTakeNewAlerts(alerts, generatedAt, &mark);
            self.alertMark = mark;
            if (fresh.count > 0 &&
                [NSUserDefaults.standardUserDefaults boolForKey:NotificationsEnabledKey]) {
              [self postAlerts:fresh];
            }
            // The daemon answers now, so the dashboard can be shown.
            if (self.awaitingDaemon) [self reloadPage:nil];
          });
        }];
  [task resume];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
  (void)notification;
  [NSUserDefaults.standardUserDefaults registerDefaults:@{NotificationsEnabledKey : @YES}];
  self.pollActivity = [NSProcessInfo.processInfo
      beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep
                        reason:@"polling for alerts"];
  [self buildMenu];
  [self buildStatusItem];

  NSRect frame = NSMakeRect(0, 0, 1440, 900);
  NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                            NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable;
  self.window = [[NSWindow alloc] initWithContentRect:frame
                                            styleMask:style
                                              backing:NSBackingStoreBuffered
                                                defer:NO];
  self.window.title = @"Switchboard";
  self.window.minSize = NSMakeSize(480, 400);
  self.window.releasedWhenClosed = NO;
  [self.window center];
  [self.window setFrameAutosaveName:@"SwitchboardMainWindow"];

  WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
  // The page leaves notifications to this app when it sees the name.
  cfg.applicationNameForUserAgent = @"SwitchboardDesktop/" SWITCHBOARD_VERSION;
  self.webView = [[WKWebView alloc] initWithFrame:frame configuration:cfg];
  self.webView.navigationDelegate = self;
  self.webView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
  self.window.contentView = self.webView;

  [self reloadPage:nil];
  [NSApp activateIgnoringOtherApps:YES];
  [self.window makeKeyAndOrderFront:nil];

  // Set before launching ends, so a click that launched the app is delivered.
  UNUserNotificationCenter.currentNotificationCenter.delegate = self;
  if ([NSUserDefaults.standardUserDefaults boolForKey:NotificationsEnabledKey]) {
    [self requestNotificationAuthorization];
  } else {
    [self refreshNotificationStatus];
  }

  [self pollGraph];
  self.pollTimer = [NSTimer scheduledTimerWithTimeInterval:5.0
                                                    target:self
                                                  selector:@selector(pollGraph)
                                                  userInfo:nil
                                                   repeats:YES];
}

- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
  (void)sender;
  if (!flag) [self.window makeKeyAndOrderFront:nil];
  return YES;
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
  (void)webView;
  NSURL *url = navigationAction.request.URL;
  if ([url.absoluteString isEqualToString:@"about:retry"]) {
    [self reloadPage:nil];
    decisionHandler(WKNavigationActionPolicyCancel);
    return;
  }
  NSString *scheme = url.scheme.lowercaseString;
  NSString *host = url.host.lowercaseString;
  BOOL isDaemon =
      [scheme isEqualToString:@"http"] &&
      url.port.unsignedIntegerValue == resolvePort(self.stateDir, self.explicitPort) &&
      ([host isEqualToString:@"switchboard.localhost"] || [host isEqualToString:@"localhost"] ||
       [host isEqualToString:@"127.0.0.1"]);
  // `about:` is the page this window writes when the daemon does not answer.
  if (isDaemon || [scheme isEqualToString:@"about"]) {
    decisionHandler(WKNavigationActionPolicyAllow);
    return;
  }
  // Links go to the system's browser or to Slack. Anything else, another
  // site over http or a file, is not shown in a window that is signed in.
  if ([scheme isEqualToString:@"https"] || [scheme isEqualToString:@"slack"]) {
    [NSWorkspace.sharedWorkspace openURL:url];
  }
  decisionHandler(WKNavigationActionPolicyCancel);
}

@end

int main(int argc, const char *argv[]) {
  @autoreleasepool {
    NSString *stateDirOverride = nil;
    NSUInteger explicitPort = 0;
    for (int i = 1; i < argc; i++) {
      if (strcmp(argv[i], "--version") == 0 || strcmp(argv[i], "-V") == 0) {
        printf("switchboard-desktop %s\n", SWITCHBOARD_VERSION);
        return 0;
      }
      if (strcmp(argv[i], "--help") == 0 || strcmp(argv[i], "-h") == 0) {
        printf("Usage: switchboard-desktop [--state-dir <dir>] [--port <port>]\n");
        return 0;
      }
      if (strcmp(argv[i], "--state-dir") == 0 && i + 1 < argc) {
        stateDirOverride = [NSString stringWithUTF8String:argv[++i]];
      } else if (strcmp(argv[i], "--port") == 0 && i + 1 < argc) {
        explicitPort = (NSUInteger)strtoul(argv[++i], NULL, 10);
      }
    }

    NSApplication *app = [NSApplication sharedApplication];
    [app setActivationPolicy:NSApplicationActivationPolicyRegular];
    SwitchboardAppDelegate *delegate = [[SwitchboardAppDelegate alloc] init];
    delegate.stateDir = resolveStateDir(stateDirOverride);
    delegate.explicitPort = explicitPort;
    app.delegate = delegate;
    [app run];
  }
  return 0;
}
