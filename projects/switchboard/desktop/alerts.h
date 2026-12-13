// The rules switchboard-desktop applies to what the daemon reports, kept
// free of AppKit so alerts_test.m can check them on their own.
#import <Foundation/Foundation.h>

/// What JavaScript's `encodeURIComponent` produces. Nil for a string with a
/// lone surrogate, which JavaScript refuses too.
NSString *SBEncodeURIComponent(NSString *raw);

/// The page's hash for a session, without `#`: what it writes when it shows
/// that session, so a deep link and the shown session compare equal. Nil when
/// the id cannot be encoded.
NSString *SBSessionFragment(NSString *session);

/// The entries of the graph's `alerts` that can be posted, each a dictionary
/// with string `key`, `session` and `title` and numeric `at`, in the daemon's
/// order. Nil when the graph has no `alerts` (an older daemon). Counts the
/// others in `skipped` and hands back the first of them in `firstSkipped`.
NSArray<NSDictionary *> *SBReadAlerts(NSDictionary *graph, NSUInteger *skipped,
                                      id *firstSkipped);

/// An alert's `detail`, which the daemon may leave out.
NSString *SBAlertDetail(NSDictionary *alert);

/// The graph's `generatedAt` (Unix ms, daemon clock), or NAN without one.
double SBGeneratedAt(NSDictionary *graph);

/// Distinct sessions among `alerts`; without them (an older daemon), sessions
/// that wait on the user or on a permission, excluding superseded copies.
NSUInteger SBSessionsNeedingYou(NSDictionary *graph, NSArray<NSDictionary *> *alerts);

/// How far this window has seen the daemon's alerts: an alert is new when the
/// daemon first listed it (`at`) after the graph that set the mark was made.
/// Both are on the daemon clock, and `at` survives daemon restarts, so neither
/// a failed poll nor a restart makes an old alert new.
typedef struct {
  BOOL set;
  double ms;
} SBAlertMark;

/// The alerts to post for one graph, advancing `mark` to its `generatedAt`.
/// The first graph after launch only sets the mark: what stands then was there
/// before the window could see it.
NSArray<NSDictionary *> *SBTakeNewAlerts(NSArray<NSDictionary *> *alerts, double generatedAt,
                                         SBAlertMark *mark);
