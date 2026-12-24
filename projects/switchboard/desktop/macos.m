#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>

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
  if (explicitPort > 0 && explicitPort <= 65535) return explicitPort;
  NSString *infoPath = [stateDir stringByAppendingPathComponent:@"daemon.json"];
  NSData *data = [NSData dataWithContentsOfFile:infoPath];
  if (data) {
    id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if ([parsed isKindOfClass:[NSDictionary class]]) {
      NSNumber *p = parsed[@"port"];
      NSNumber *pidNum = parsed[@"pid"];
      if ([p isKindOfClass:[NSNumber class]] && [pidNum isKindOfClass:[NSNumber class]]) {
        NSUInteger port = p.unsignedIntegerValue;
        long long pid = pidNum.longLongValue;
        // Mirror actions::daemon_port: require a live PID owned by this user
        // before sending the daemon token over loopback.
        if (port > 0 && port <= 65535 && pid > 0 && kill((pid_t)pid, 0) == 0) {
          return port;
        }
      }
    }
  }
  return 0;
}

@interface SwitchboardNoRedirectDelegate : NSObject <NSURLSessionTaskDelegate>
@end

@implementation SwitchboardNoRedirectDelegate

- (void)URLSession:(NSURLSession *)session
                          task:(NSURLSessionTask *)task
    willPerformHTTPRedirection:(NSHTTPURLResponse *)response
                    newRequest:(NSURLRequest *)request
             completionHandler:(void (^)(NSURLRequest *_Nullable))completionHandler {
  (void)session;
  (void)task;
  (void)response;
  (void)request;
  completionHandler(nil);
}

@end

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

@interface SwitchboardAppDelegate : NSObject <NSApplicationDelegate, WKNavigationDelegate>
@property(nonatomic, copy) NSString *stateDir;
@property(nonatomic, assign) NSUInteger explicitPort;
@property(nonatomic, strong) NSWindow *window;
@property(nonatomic, strong) WKWebView *webView;
@property(nonatomic, strong) NSStatusItem *statusItem;
@property(nonatomic, strong) NSTimer *pollTimer;
@property(nonatomic, strong) NSURLSession *pollSession;
@property(nonatomic, assign) BOOL pollInFlight;
@property(nonatomic, assign) NSUInteger loadedPort;
@property(nonatomic, copy) NSString *loadedToken;
/// The window does not show the dashboard signed in: the daemon did not
/// answer, or there was no token yet. The poll loads it again once it can.
@property(nonatomic, assign) BOOL awaitingDaemon;
@end

@implementation SwitchboardAppDelegate

- (NSURL *)dashboardURLForPort:(NSUInteger)port {
  NSString *urlStr =
      [NSString stringWithFormat:@"http://switchboard.localhost:%lu/", (unsigned long)port];
  return [NSURL URLWithString:urlStr];
}

- (void)loadDashboardWithCookie {
  NSUInteger port = resolvePort(self.stateDir, self.explicitPort);
  NSString *token = readToken(self.stateDir);
  if (port == 0 || !token) {
    self.awaitingDaemon = YES;
    self.loadedPort = 0;
    self.loadedToken = nil;
    [self showOfflineMessage:(port == 0 ? @"Switchboard daemon is not running." : @"Daemon token is not available yet.")
                        port:port];
    return;
  }
  NSURL *url = [self dashboardURLForPort:port];
  self.awaitingDaemon = NO;
  self.loadedPort = port;
  self.loadedToken = token;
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
            NSURL *cur = self.webView.URL;
            if (cur && [cur.host.lowercaseString isEqualToString:@"switchboard.localhost"] &&
                cur.port.unsignedIntegerValue == port) {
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

- (void)showOfflineMessage:(NSString *)message port:(NSUInteger)port {
  NSString *why = message ?: @"";
  why = [why stringByReplacingOccurrencesOfString:@"&" withString:@"&amp;"];
  why = [why stringByReplacingOccurrencesOfString:@"<" withString:@"&lt;"];
  why = [why stringByReplacingOccurrencesOfString:@">" withString:@"&gt;"];
  NSString *detail =
      port > 0 ? [NSString stringWithFormat:@"Port %lu: %@", (unsigned long)port, why] : why;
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
           "<body><h2>Switchboard is not responding</h2>"
           "<p>%@</p>"
           "<p>The dashboard loads automatically once the daemon starts.</p>"
           "<div class=\"actions\"><a class=\"btn\" href=\"about:retry\">Retry</a>"
           "<span>or press <kbd>&#8984;R</kbd></span></div></body>",
          detail];
  [self.webView loadHTMLString:page baseURL:nil];
}

/// Says why the window is empty, where it used to stay white: the daemon is
/// not up yet, or launchd is restarting it.
- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
  (void)webView;
  (void)navigation;
  // A load that a newer one replaced did not fail.
  if ([error.domain isEqualToString:NSURLErrorDomain] && error.code == NSURLErrorCancelled) return;
  self.awaitingDaemon = YES;
  [self showOfflineMessage:error.localizedDescription
                      port:resolvePort(self.stateDir, self.explicitPort)];
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
  [self webView:webView didFailProvisionalNavigation:navigation withError:error];
}

- (void)pollWaitingCount {
  if (self.pollInFlight) return;
  NSUInteger port = resolvePort(self.stateDir, self.explicitPort);
  NSString *token = readToken(self.stateDir);
  if (port == 0 || !token) {
    self.statusItem.button.title = @"SB";
    if (self.loadedToken == nil) self.awaitingDaemon = YES;
    return;
  }
  NSURL *url = [NSURL
      URLWithString:[NSString stringWithFormat:@"http://127.0.0.1:%lu/api/graph",
                                               (unsigned long)port]];
  NSMutableURLRequest *req = [NSMutableURLRequest requestWithURL:url];
  [req setValue:[NSString stringWithFormat:@"switchboard.localhost:%lu", (unsigned long)port]
      forHTTPHeaderField:@"Host"];
  [req setValue:[NSString stringWithFormat:@"Bearer %@", token]
      forHTTPHeaderField:@"Authorization"];
  req.timeoutInterval = 3.0;

  self.pollInFlight = YES;
  NSURLSessionDataTask *task = [self.pollSession
      dataTaskWithRequest:req
        completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {
          NSInteger statusCode = [response isKindOfClass:[NSHTTPURLResponse class]]
                                     ? ((NSHTTPURLResponse *)response).statusCode
                                     : 0;
          if (error || !data || statusCode != 200) {
            dispatch_async(dispatch_get_main_queue(), ^{
              self.pollInFlight = NO;
              // Do not flip awaitingDaemon on a transient poll timeout when the
              // dashboard is already loaded: the page's own SSE reconnects
              // without wiping unsaved drafts or scroll state.
              self.statusItem.button.title = @"SB";
            });
            return;
          }
          id json = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
          if (![json isKindOfClass:[NSDictionary class]]) {
            dispatch_async(dispatch_get_main_queue(), ^{
              self.pollInFlight = NO;
            });
            return;
          }
          // Sessions that wait, each once, excluding superseded copies.
          NSMutableSet<NSString *> *waitingSessions = [NSMutableSet set];
          NSArray *sessions = json[@"sessions"];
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
          NSArray *perms = json[@"pendingPermissions"];
          if ([perms isKindOfClass:[NSArray class]]) {
            for (id perm in perms) {
              if ([perm isKindOfClass:[NSDictionary class]] &&
                  [perm[@"session"] isKindOfClass:[NSString class]]) {
                [waitingSessions addObject:perm[@"session"]];
              }
            }
          }
          NSUInteger waiting = waitingSessions.count;
          dispatch_async(dispatch_get_main_queue(), ^{
            self.pollInFlight = NO;
            self.statusItem.button.title =
                waiting > 0 ? [NSString stringWithFormat:@"SB · %lu", (unsigned long)waiting]
                            : @"SB";
            // Load/reload only when startup failed, or the daemon moved port or rotated its token.
            BOOL needsReload = self.awaitingDaemon || self.loadedPort != port ||
                               ![token isEqualToString:self.loadedToken];
            if (needsReload) [self reloadPage:nil];
          });
        }];
  [task resume];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
  (void)notification;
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
  self.webView = [[WKWebView alloc] initWithFrame:frame configuration:cfg];
  self.webView.navigationDelegate = self;
  self.webView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
  self.window.contentView = self.webView;

  self.pollSession =
      [NSURLSession sessionWithConfiguration:[NSURLSessionConfiguration ephemeralSessionConfiguration]
                                    delegate:[[SwitchboardNoRedirectDelegate alloc] init]
                               delegateQueue:nil];

  [self reloadPage:nil];
  [NSApp activateIgnoringOtherApps:YES];
  [self.window makeKeyAndOrderFront:nil];

  [self pollWaitingCount];
  self.pollTimer = [NSTimer scheduledTimerWithTimeInterval:5.0
                                                    target:self
                                                  selector:@selector(pollWaitingCount)
                                                  userInfo:nil
                                                   repeats:YES];
  self.pollTimer.tolerance = 1.0;
}

- (void)applicationWillTerminate:(NSNotification *)notification {
  (void)notification;
  [self.pollTimer invalidate];
  self.pollTimer = nil;
  [self.pollSession invalidateAndCancel];
  self.pollSession = nil;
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
    self.pollSession =
      [NSURLSession sessionWithConfiguration:[NSURLSessionConfiguration ephemeralSessionConfiguration]
                                    delegate:[[SwitchboardNoRedirectDelegate alloc] init]
                               delegateQueue:nil];

  [self reloadPage:nil];
    decisionHandler(WKNavigationActionPolicyCancel);
    return;
  }
  NSString *scheme = url.scheme.lowercaseString;
  NSString *host = url.host.lowercaseString;
  NSUInteger daemonPort = resolvePort(self.stateDir, self.explicitPort);
  BOOL isDaemon =
      daemonPort > 0 && [scheme isEqualToString:@"http"] && url.port != nil &&
      url.port.unsignedIntegerValue == daemonPort &&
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
        printf("switchboard-desktop 0.2.0\n");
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
