#import <Cocoa/Cocoa.h>
#import <UserNotifications/UserNotifications.h>
#import <WebKit/WebKit.h>
#include <stdio.h>
#include <string.h>

static NSString *const NotificationsEnabledKey = @"NotificationsEnabled";
static NSString *const NotificationSessionKey = @"session";
/// How long a key that left `attention` still counts as notified, so a reason
/// that flaps out and back (a transient error on the daemon side) notifies
/// once.
static const NSTimeInterval SeenAttentionLifetime = 24 * 60 * 60;
/// Bounds what is remembered should the daemon mint many keys in a day.
static const NSUInteger SeenAttentionLimit = 4096;

/// What JavaScript's `encodeURIComponent` produces, so a deep link matches the
/// hash the page writes. Nil for a string with a lone surrogate.
static NSString *encodeURIComponent(NSString *raw) {
  static NSCharacterSet *unreserved;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    unreserved = [NSCharacterSet
        characterSetWithCharactersInString:@"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
                                           @"0123456789-_.!~*'()"];
  });
  return [raw stringByAddingPercentEncodingWithAllowedCharacters:unreserved];
}

/// One reason a session wants the user, from the daemon's `attention` list.
@interface SwitchboardAttention : NSObject
/// Stable while the reason stands; a new reason gets a new key.
@property(nonatomic, copy, readonly) NSString *key;
@property(nonatomic, copy, readonly) NSString *session;
@property(nonatomic, copy, readonly) NSString *title;
@property(nonatomic, copy, readonly) NSString *detail;
@end

@implementation SwitchboardAttention

- (instancetype)initWithKey:(NSString *)key
                    session:(NSString *)session
                      title:(NSString *)title
                     detail:(NSString *)detail {
  if ((self = [super init])) {
    _key = [key copy];
    _session = [session copy];
    _title = [title copy];
    _detail = [detail copy];
  }
  return self;
}

/// Nil for an entry this window cannot notify about or link to. `kind` and
/// `at` are not read: the title and detail already say what happened, and a
/// kind added later must still notify.
+ (instancetype)attentionFromJSON:(id)json {
  if (![json isKindOfClass:[NSDictionary class]]) return nil;
  NSDictionary *entry = json;
  NSString *key = entry[@"key"];
  NSString *session = entry[@"session"];
  NSString *title = entry[@"title"];
  NSString *detail = entry[@"detail"];
  if (![key isKindOfClass:[NSString class]] || key.length == 0 ||
      ![session isKindOfClass:[NSString class]] || encodeURIComponent(session).length == 0 ||
      ![title isKindOfClass:[NSString class]] || ![detail isKindOfClass:[NSString class]]) {
    return nil;
  }
  return [[self alloc] initWithKey:key session:session title:title detail:detail];
}

@end

/// The graph's `attention` entries, or nil when the daemon is older and sends
/// none.
static NSArray<SwitchboardAttention *> *parseAttention(NSDictionary *graph) {
  NSArray *raw = graph[@"attention"];
  if (![raw isKindOfClass:[NSArray class]]) return nil;
  NSMutableArray<SwitchboardAttention *> *items = [NSMutableArray arrayWithCapacity:raw.count];
  for (id entry in raw) {
    SwitchboardAttention *item = [SwitchboardAttention attentionFromJSON:entry];
    if (item) [items addObject:item];
  }
  return items;
}

/// Sessions that wait, each once, excluding superseded copies, for a daemon
/// that sends no `attention`.
static NSUInteger legacyWaitingCount(NSDictionary *graph) {
  NSMutableSet<NSString *> *waitingSessions = [NSMutableSet set];
  NSArray *sessions = graph[@"sessions"];
  if ([sessions isKindOfClass:[NSArray class]]) {
    for (id item in sessions) {
      if ([item isKindOfClass:[NSDictionary class]] &&
          [item[@"activity"] isEqual:@"waitingOnUser"] &&
          (item[@"supersededBy"] == nil || item[@"supersededBy"] == [NSNull null]) &&
          [item[@"id"] isKindOfClass:[NSString class]]) {
        [waitingSessions addObject:item[@"id"]];
      }
    }
  }
  NSArray *perms = graph[@"pendingPermissions"];
  if ([perms isKindOfClass:[NSArray class]]) {
    for (id perm in perms) {
      if ([perm isKindOfClass:[NSDictionary class]] &&
          [perm[@"session"] isKindOfClass:[NSString class]]) {
        [waitingSessions addObject:perm[@"session"]];
      }
    }
  }
  return waitingSessions.count;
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
/// The session a clicked notification asked for, kept until the dashboard
/// shows it: the daemon may be down when the click arrives.
@property(nonatomic, copy) NSString *requestedSession;
/// Attention keys already notified or present at a baseline, with when each
/// was last present.
@property(nonatomic, strong) NSMutableDictionary<NSString *, NSDate *> *seenAttention;
/// Whether `seenAttention` holds what the daemon reported since it last
/// answered after a gap. Until then nothing is new: the items were there
/// before this window could see them.
@property(nonatomic, assign) BOOL attentionBaselined;
@end

@implementation SwitchboardAppDelegate

/// The dashboard, deep-linked to `requestedSession` when there is one.
- (NSURL *)dashboardURL {
  NSUInteger port = resolvePort(self.stateDir, self.explicitPort);
  NSString *encoded = self.requestedSession ? encodeURIComponent(self.requestedSession) : nil;
  NSString *fragment = encoded ? [@"#session=" stringByAppendingString:encoded] : @"";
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
  NSURL *url = [self dashboardURL];
  if (!token) {
    self.awaitingDaemon = YES;
    [self.webView loadRequest:[NSURLRequest requestWithURL:url]];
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
            BOOL onDashboard = [self isDashboardURL:self.webView.URL];
            if (self.requestedSession) {
              // Read now, not when the cookie was asked for: a click may have
              // come in since.
              [self.webView loadRequest:[NSURLRequest requestWithURL:[self dashboardURL]]];
              // On the loaded dashboard this only changes the hash, a
              // same-document navigation that reports no finish.
              if (onDashboard) self.requestedSession = nil;
            } else if (onDashboard) {
              [self.webView reload];
            } else {
              [self.webView loadRequest:[NSURLRequest requestWithURL:url]];
            }
          });
        }];
  } else {
    [self.webView loadRequest:[NSURLRequest requestWithURL:url]];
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
  self.notificationsItem.state = [NSUserDefaults.standardUserDefaults
                                     boolForKey:NotificationsEnabledKey]
                                     ? NSControlStateValueOn
                                     : NSControlStateValueOff;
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
  self.notificationsItem.state = enabled ? NSControlStateValueOn : NSControlStateValueOff;
  if (enabled) [self requestNotificationAuthorization];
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
                    }];
}

/// Notes what the daemon reports now and notifies about each reason that is
/// new since the baseline.
- (void)noteAttention:(NSArray<SwitchboardAttention *> *)items {
  NSDate *now = [NSDate date];
  NSMutableArray<SwitchboardAttention *> *fresh = [NSMutableArray array];
  for (SwitchboardAttention *item in items) {
    if (!self.seenAttention[item.key]) [fresh addObject:item];
    self.seenAttention[item.key] = now;
  }
  [self forgetAttentionBefore:[now dateByAddingTimeInterval:-SeenAttentionLifetime]];
  if (!self.attentionBaselined) {
    self.attentionBaselined = YES;
    return;
  }
  if (fresh.count == 0 ||
      ![NSUserDefaults.standardUserDefaults boolForKey:NotificationsEnabledKey]) {
    return;
  }
  [self postAttention:fresh];
}

- (void)forgetAttentionBefore:(NSDate *)cutoff {
  NSMutableArray<NSString *> *stale = [NSMutableArray array];
  [self.seenAttention enumerateKeysAndObjectsUsingBlock:^(NSString *key, NSDate *last, BOOL *stop) {
    (void)stop;
    if ([last compare:cutoff] == NSOrderedAscending) [stale addObject:key];
  }];
  [self.seenAttention removeObjectsForKeys:stale];
  if (self.seenAttention.count <= SeenAttentionLimit) return;
  NSArray<NSString *> *oldestFirst =
      [self.seenAttention keysSortedByValueUsingSelector:@selector(compare:)];
  [self.seenAttention
      removeObjectsForKeys:[oldestFirst subarrayWithRange:NSMakeRange(0, oldestFirst.count -
                                                                             SeenAttentionLimit)]];
}

/// Without authorization the menu-bar count is all the user gets; the
/// settings are read each time because the user can change them in System
/// Settings at any moment.
- (void)postAttention:(NSArray<SwitchboardAttention *> *)items {
  UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
  [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
    UNAuthorizationStatus status = settings.authorizationStatus;
    if (status != UNAuthorizationStatusAuthorized && status != UNAuthorizationStatusProvisional) {
      NSLog(@"notifications not authorized (status %ld); %lu not posted", (long)status,
            (unsigned long)items.count);
      return;
    }
    for (SwitchboardAttention *item in items) {
      UNMutableNotificationContent *content = [[UNMutableNotificationContent alloc] init];
      content.title = item.title;
      content.body = item.detail;
      content.sound = UNNotificationSound.defaultSound;
      content.threadIdentifier = item.session;
      content.userInfo = @{NotificationSessionKey : item.session};
      UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:item.key
                                                                            content:content
                                                                            trigger:nil];
      [center addNotificationRequest:request
               withCompletionHandler:^(NSError *error) {
                 if (error) {
                   NSLog(@"notification %@ failed: %@", item.key, error);
                 } else {
                   NSLog(@"notification %@ posted for session %@", item.key, item.session);
                 }
               }];
    }
  }];
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
  (void)center;
  NSString *session = notification.request.content.userInfo[NotificationSessionKey];
  dispatch_async(dispatch_get_main_queue(), ^{
    // The page writes `#session=<id>` for the session it shows.
    BOOL showing = NSApp.isActive && self.window.isKeyWindow &&
                   [session isKindOfClass:[NSString class]] &&
                   [self isDashboardURL:self.webView.URL] &&
                   [self.webView.URL.fragment.stringByRemovingPercentEncoding
                       isEqualToString:[@"session=" stringByAppendingString:session]];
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
  dispatch_async(dispatch_get_main_queue(), ^{
    if ([session isKindOfClass:[NSString class]]) self.requestedSession = session;
    [NSApp activateIgnoringOtherApps:YES];
    [self.window makeKeyAndOrderFront:nil];
    [self loadDashboardWithCookie];
    completionHandler();
  });
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
  (void)navigation;
  if ([self isDashboardURL:webView.URL]) self.requestedSession = nil;
}

/// The daemon did not answer, so what it reports when it does again is a new
/// baseline.
- (void)lostDaemon {
  self.awaitingDaemon = YES;
  self.attentionBaselined = NO;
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
          NSArray<SwitchboardAttention *> *attention = parseAttention(json);
          // Sessions, not reasons: one session can want the user twice.
          NSUInteger waiting =
              attention ? [NSSet setWithArray:[attention valueForKey:@"session"]].count
                        : legacyWaitingCount(json);
          dispatch_async(dispatch_get_main_queue(), ^{
            self.statusItem.button.title =
                waiting > 0 ? [NSString stringWithFormat:@"SB · %lu", (unsigned long)waiting]
                            : @"SB";
            [self noteAttention:attention ?: @[]];
            // The daemon answers now, so the dashboard can be shown.
            if (self.awaitingDaemon) [self reloadPage:nil];
          });
        }];
  [task resume];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
  (void)notification;
  [NSUserDefaults.standardUserDefaults registerDefaults:@{NotificationsEnabledKey : @YES}];
  self.seenAttention = [NSMutableDictionary dictionary];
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
