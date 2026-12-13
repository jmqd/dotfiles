// Checks alerts.m. Built and run by the derivation's check phase on macOS.
#import "alerts.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>

static int failures = 0;

static void check(BOOL ok, int line, NSString *what) {
  if (ok) return;
  failures++;
  fprintf(stderr, "alerts_test.m:%d: %s\n", line, what.UTF8String);
}

#define CHECK(cond) check((cond), __LINE__, @#cond)
#define CHECK_EQUAL(actual, expected)                                                \
  do {                                                                               \
    id a_ = (actual);                                                                \
    id e_ = (expected);                                                              \
    check([a_ isEqual:e_] || (a_ == nil && e_ == nil), __LINE__,                     \
          [NSString stringWithFormat:@"%s is %@, expected %@", #actual, a_, e_]);    \
  } while (0)

static NSDictionary *graph(NSString *json) {
  NSData *data = [json dataUsingEncoding:NSUTF8StringEncoding];
  NSDictionary *parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
  if (![parsed isKindOfClass:[NSDictionary class]]) {
    fprintf(stderr, "bad fixture: %s\n", json.UTF8String);
    exit(2);
  }
  return parsed;
}

static NSArray<NSDictionary *> *alerts(NSString *json) {
  NSUInteger skipped;
  id first;
  return SBReadAlerts(graph(json), &skipped, &first);
}

static NSArray<NSString *> *keys(NSArray<NSDictionary *> *items) {
  return [items valueForKey:@"key"];
}

static void encodesLikeJavaScript(void) {
  // Expected values are what node's encodeURIComponent returns.
  NSDictionary<NSString *, NSString *> *cases = @{
    @"AZaz09-_.!~*'()" : @"AZaz09-_.!~*'()",
    @"a b" : @"a%20b",
    @"a/b" : @"a%2Fb",
    @"#x" : @"%23x",
    @"100%" : @"100%25",
    @"\u00e9" : @"%C3%A9",
    @"\u65e5\u672c" : @"%E6%97%A5%E6%9C%AC",
    @"\U0001F600" : @"%F0%9F%98%80",
    @":@?&=+$,;" : @"%3A%40%3F%26%3D%2B%24%2C%3B",
  };
  for (NSString *raw in cases) CHECK_EQUAL(SBEncodeURIComponent(raw), cases[raw]);
  unichar lone = 0xD800;
  CHECK_EQUAL(SBEncodeURIComponent([NSString stringWithCharacters:&lone length:1]), nil);
  CHECK_EQUAL(SBSessionFragment(@"s/x y#%"), @"session=s%2Fx%20y%23%25");
}

static void readsAlerts(void) {
  NSUInteger skipped = 99;
  id first = @"stale";
  CHECK_EQUAL(SBReadAlerts(graph(@"{\"sessions\":[]}"), &skipped, &first), nil);
  CHECK(skipped == 0);
  CHECK_EQUAL(first, nil);
  CHECK_EQUAL(SBReadAlerts(graph(@"{\"alerts\":null}"), &skipped, &first), nil);

  NSArray<NSDictionary *> *read = SBReadAlerts(
      graph(@"{\"alerts\":["
            @"{\"key\":\"full\",\"session\":\"s1\",\"kind\":\"question\",\"title\":\"T\","
            @"\"detail\":\"D\",\"at\":5},"
            @"{\"key\":\"bare\",\"session\":\"s1\",\"title\":\"T\",\"at\":6.5},"
            @"{\"key\":7,\"session\":\"s1\",\"title\":\"T\",\"at\":5},"
            @"{\"key\":\"untitled\",\"session\":\"s1\",\"at\":5},"
            @"{\"key\":\"textual\",\"session\":\"s1\",\"title\":\"T\",\"at\":\"5\"},"
            @"{\"key\":\"boolean\",\"session\":\"s1\",\"title\":\"T\",\"at\":true},"
            @"\"loose\","
            @"{\"key\":\"newkind\",\"session\":\"s2\",\"kind\":\"later\",\"title\":\"T\",\"at\":1}"
            @"]}"),
      &skipped, &first);
  CHECK_EQUAL(keys(read), (@[ @"full", @"bare", @"newkind" ]));
  CHECK(skipped == 5);
  CHECK_EQUAL(first[@"key"], @7);
  CHECK_EQUAL(SBAlertDetail(read[0]), @"D");
  CHECK_EQUAL(SBAlertDetail(read[1]), @"");
}

static void readsGeneratedAt(void) {
  CHECK(SBGeneratedAt(graph(@"{\"generatedAt\":1700000000123}")) == 1700000000123.0);
  CHECK(isnan(SBGeneratedAt(graph(@"{}"))));
  CHECK(isnan(SBGeneratedAt(graph(@"{\"generatedAt\":\"1\"}"))));
}

static void postsWhatIsNewSinceTheMark(void) {
  SBAlertMark mark = {0};
  NSArray<NSDictionary *> *standing = alerts(
      @"{\"alerts\":[{\"key\":\"old\",\"session\":\"s\",\"title\":\"T\",\"at\":900}]}");
  CHECK_EQUAL(SBTakeNewAlerts(standing, 1000, &mark), @[]);
  CHECK(mark.set && mark.ms == 1000);

  // Polls failed in between; what the daemon listed meanwhile is still new.
  NSArray<NSDictionary *> *later = alerts(
      @"{\"alerts\":[{\"key\":\"old\",\"session\":\"s\",\"title\":\"T\",\"at\":900},"
      @"{\"key\":\"edge\",\"session\":\"s\",\"title\":\"T\",\"at\":1000},"
      @"{\"key\":\"new\",\"session\":\"s\",\"title\":\"T\",\"at\":5000}]}");
  CHECK_EQUAL(keys(SBTakeNewAlerts(later, 10000, &mark)), @[ @"new" ]);
  CHECK(mark.ms == 10000);

  // The daemon restarted and lists the same reasons with their first `at`.
  CHECK_EQUAL(SBTakeNewAlerts(later, 12000, &mark), @[]);

  // A daemon without `alerts` only moves the mark.
  CHECK_EQUAL(SBTakeNewAlerts(nil, 20000, &mark), @[]);
  CHECK(mark.ms == 20000);
  NSArray<NSDictionary *> *meanwhile = alerts(
      @"{\"alerts\":[{\"key\":\"meanwhile\",\"session\":\"s\",\"title\":\"T\",\"at\":15000}]}");
  CHECK_EQUAL(SBTakeNewAlerts(meanwhile, 21000, &mark), @[]);

  // The mark never moves back.
  CHECK_EQUAL(SBTakeNewAlerts(nil, 100, &mark), @[]);
  CHECK(mark.ms == 21000);
  CHECK_EQUAL(SBTakeNewAlerts(nil, NAN, &mark), @[]);
  CHECK(mark.ms == 21000);
}

static void firstGraphWithoutGeneratedAtSetsNoMark(void) {
  SBAlertMark mark = {0};
  NSArray<NSDictionary *> *standing = alerts(
      @"{\"alerts\":[{\"key\":\"old\",\"session\":\"s\",\"title\":\"T\",\"at\":900}]}");
  CHECK_EQUAL(SBTakeNewAlerts(standing, NAN, &mark), @[]);
  CHECK(!mark.set);
  CHECK_EQUAL(SBTakeNewAlerts(standing, 1000, &mark), @[]);
  CHECK(mark.set && mark.ms == 1000);
}

static void countsSessionsThatNeedYou(void) {
  NSDictionary *withAlerts = graph(
      @"{\"sessions\":[{\"id\":\"w\",\"activity\":\"waitingOnUser\"}],"
      @"\"alerts\":[{\"key\":\"1\",\"session\":\"a\",\"title\":\"T\",\"at\":1},"
      @"{\"key\":\"2\",\"session\":\"a\",\"title\":\"T\",\"at\":2},"
      @"{\"key\":\"3\",\"session\":\"b\",\"title\":\"T\",\"at\":3},"
      @"{\"key\":\"4\",\"session\":\"c\",\"at\":3}]}");
  NSUInteger skipped;
  id first;
  CHECK(SBSessionsNeedingYou(withAlerts, SBReadAlerts(withAlerts, &skipped, &first)) == 2);

  NSDictionary *none = graph(
      @"{\"sessions\":[{\"id\":\"w\",\"activity\":\"waitingOnUser\"}],\"alerts\":[]}");
  CHECK(SBSessionsNeedingYou(none, SBReadAlerts(none, &skipped, &first)) == 0);

  NSDictionary *legacy = graph(
      @"{\"sessions\":[{\"id\":\"w\",\"activity\":\"waitingOnUser\"},"
      @"{\"id\":\"old\",\"activity\":\"waitingOnUser\",\"supersededBy\":\"w\"},"
      @"{\"id\":\"busy\",\"activity\":\"working\",\"supersededBy\":null}],"
      @"\"pendingPermissions\":[{\"session\":\"w\"},{\"session\":\"p\"}]}");
  CHECK(SBSessionsNeedingYou(legacy, SBReadAlerts(legacy, &skipped, &first)) == 2);
}

int main(void) {
  @autoreleasepool {
    encodesLikeJavaScript();
    readsAlerts();
    readsGeneratedAt();
    postsWhatIsNewSinceTheMark();
    firstGraphWithoutGeneratedAtSetsNoMark();
    countsSessionsThatNeedYou();
  }
  if (failures > 0) {
    fprintf(stderr, "%d check(s) failed\n", failures);
    return 1;
  }
  printf("alerts_test: all checks passed\n");
  return 0;
}
