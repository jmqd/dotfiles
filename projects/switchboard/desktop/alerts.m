#import "alerts.h"

#include <math.h>

/// JSON booleans come back as NSNumber too.
static BOOL isJSONNumber(id value) {
  return [value isKindOfClass:[NSNumber class]] &&
         CFGetTypeID((__bridge CFTypeRef)value) != CFBooleanGetTypeID();
}

NSString *SBEncodeURIComponent(NSString *raw) {
  static NSCharacterSet *unreserved;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    unreserved = [NSCharacterSet
        characterSetWithCharactersInString:@"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
                                           @"0123456789-_.!~*'()"];
  });
  return [raw stringByAddingPercentEncodingWithAllowedCharacters:unreserved];
}

NSString *SBSessionFragment(NSString *session) {
  NSString *encoded = SBEncodeURIComponent(session);
  return encoded ? [@"session=" stringByAppendingString:encoded] : nil;
}

NSArray<NSDictionary *> *SBReadAlerts(NSDictionary *graph, NSUInteger *skipped,
                                      id *firstSkipped) {
  *skipped = 0;
  *firstSkipped = nil;
  NSArray *raw = graph[@"alerts"];
  if (![raw isKindOfClass:[NSArray class]]) return nil;
  NSMutableArray<NSDictionary *> *alerts = [NSMutableArray arrayWithCapacity:raw.count];
  for (id entry in raw) {
    if ([entry isKindOfClass:[NSDictionary class]] &&
        [entry[@"key"] isKindOfClass:[NSString class]] &&
        [entry[@"session"] isKindOfClass:[NSString class]] &&
        [entry[@"title"] isKindOfClass:[NSString class]] && isJSONNumber(entry[@"at"])) {
      [alerts addObject:entry];
    } else {
      if (*skipped == 0) *firstSkipped = entry;
      *skipped += 1;
    }
  }
  return alerts;
}

NSString *SBAlertDetail(NSDictionary *alert) {
  NSString *detail = alert[@"detail"];
  return [detail isKindOfClass:[NSString class]] ? detail : @"";
}

double SBGeneratedAt(NSDictionary *graph) {
  id value = graph[@"generatedAt"];
  return isJSONNumber(value) ? [value doubleValue] : NAN;
}

NSUInteger SBSessionsNeedingYou(NSDictionary *graph, NSArray<NSDictionary *> *alerts) {
  NSMutableSet<NSString *> *sessions = [NSMutableSet set];
  if (alerts) {
    for (NSDictionary *alert in alerts) [sessions addObject:alert[@"session"]];
    return sessions.count;
  }
  NSArray *live = graph[@"sessions"];
  if ([live isKindOfClass:[NSArray class]]) {
    for (id item in live) {
      if ([item isKindOfClass:[NSDictionary class]] &&
          [item[@"activity"] isEqual:@"waitingOnUser"] &&
          (item[@"supersededBy"] == nil || item[@"supersededBy"] == [NSNull null]) &&
          [item[@"id"] isKindOfClass:[NSString class]]) {
        [sessions addObject:item[@"id"]];
      }
    }
  }
  NSArray *perms = graph[@"pendingPermissions"];
  if ([perms isKindOfClass:[NSArray class]]) {
    for (id perm in perms) {
      if ([perm isKindOfClass:[NSDictionary class]] &&
          [perm[@"session"] isKindOfClass:[NSString class]]) {
        [sessions addObject:perm[@"session"]];
      }
    }
  }
  return sessions.count;
}

NSArray<NSDictionary *> *SBTakeNewAlerts(NSArray<NSDictionary *> *alerts, double generatedAt,
                                         SBAlertMark *mark) {
  if (!mark->set) {
    // Without `generatedAt` there is nothing to mark, and the next graph is
    // the first.
    if (!isnan(generatedAt)) *mark = (SBAlertMark){.set = YES, .ms = generatedAt};
    return @[];
  }
  NSMutableArray<NSDictionary *> *fresh = [NSMutableArray array];
  for (NSDictionary *alert in alerts) {
    if ([alert[@"at"] doubleValue] > mark->ms) [fresh addObject:alert];
  }
  if (!isnan(generatedAt)) mark->ms = fmax(mark->ms, generatedAt);
  return fresh;
}
