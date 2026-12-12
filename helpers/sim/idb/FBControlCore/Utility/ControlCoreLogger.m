/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

#import "ControlCoreLogger.h"

#import <FBControlCore/FBControlCore-Swift.h>

#import "DataConsumer.h"

#if defined(__apple_build_version__)

#include <os/log.h>

static const char *LoggerSubsystem = "com.facebook.fbcontrolcore";

@interface FBControlCoreLogger_OSLog : NSObject <ControlCoreLogger>

@property (nonatomic, readonly, strong) os_log_t client;

@end

@implementation FBControlCoreLogger_OSLog

@synthesize level = _level;
@synthesize name = _name;

- (instancetype)initWithClient:(os_log_t)client name:(NSString *)name level:(FBControlCoreLogLevel)level
{
  self = [super init];
  if (!self) {
    return nil;
  }

  _client = client;
  _name = name;
  _level = level;

  return self;
}

- (id<ControlCoreLogger>)log:(NSString *)message
{
  switch (self.level) {
    case FBControlCoreLogLevelError:
      os_log_error(self.client, "%{public}s", message.UTF8String);
      break;
    case FBControlCoreLogLevelInfo:
      os_log_info(self.client, "%{public}s", message.UTF8String);
      break;
    case FBControlCoreLogLevelDebug:
      os_log_debug(self.client, "%{public}s", message.UTF8String);
      break;
    case FBControlCoreLogLevelMultiple:
    default:
      os_log(self.client, "%{public}s", message.UTF8String);
      break;
  }
  return self;
}

- (id<ControlCoreLogger>)info
{
  return [[self.class alloc] initWithClient:self.client name:self.name level:FBControlCoreLogLevelInfo];
}

- (id<ControlCoreLogger>)debug
{
  return [[self.class alloc] initWithClient:self.client name:self.name level:FBControlCoreLogLevelDebug];
}

- (id<ControlCoreLogger>)error
{
  return [[self.class alloc] initWithClient:self.client name:self.name level:FBControlCoreLogLevelError];
}

- (id<ControlCoreLogger>)withName:(NSString *)name
{
  os_log_t client = os_log_create(LoggerSubsystem, name.UTF8String);
  return [[self.class alloc] initWithClient:client name:name level:self.level];
}

- (id<ControlCoreLogger>)withDateFormatEnabled:(BOOL)dateFormat
{
  return self;
}

@end

#endif

@interface FBControlCoreLogger_NSLog : NSObject <ControlCoreLogger>

@end

@implementation FBControlCoreLogger_NSLog

@synthesize name = _name;
@synthesize level = _level;

- (instancetype)initWithname:(NSString *)name level:(FBControlCoreLogLevel)level
{
  self = [super init];
  if (!self) {
    return nil;
  }

  _name = name;
  _level = level;

  return self;
}

- (id<ControlCoreLogger>)log:(NSString *)message
{
  NSString *string = self.name ? [NSString stringWithFormat:@"[%@] %@", self.name, message] : message;
  NSLog(@"%@", string);
  return self;
}

- (id<ControlCoreLogger>)info
{
  return self;
}

- (id<ControlCoreLogger>)debug
{
  return self;
}

- (id<ControlCoreLogger>)error
{
  return self;
}

- (id<ControlCoreLogger>)withName:(NSString *)name
{
  return [[self.class alloc] initWithname:name level:self.level];
}

- (id<ControlCoreLogger>)withDateFormatEnabled:(BOOL)dateFormat
{
  return self;
}

@end

@implementation FBCompositeLogger

- (instancetype)initWithLoggers:(NSArray<id<ControlCoreLogger>> *)loggers
{
  self = [super init];
  if (!self) {
    return nil;
  }

  _loggers = loggers;

  return self;
}

- (id<ControlCoreLogger>)log:(NSString *)message
{
  message = [FBControlCoreLoggerFactory loggableStringLine:message];
  if (!message) {
    return self;
  }
  for (id<ControlCoreLogger> logger in self.loggers) {
    [logger log:message];
  }
  return self;
}

- (id<ControlCoreLogger>)info
{
  return [self loggerByApplyingSelector:_cmd];
}

- (id<ControlCoreLogger>)debug
{
  return [self loggerByApplyingSelector:_cmd];
}

- (id<ControlCoreLogger>)error
{
  return [self loggerByApplyingSelector:_cmd];
}

- (id<ControlCoreLogger>)withName:(NSString *)name
{
  return [self loggerByApplyingSelector:_cmd object:name];
}

- (id<ControlCoreLogger>)withDateFormatEnabled:(BOOL)dateFormat
{
  return [self loggerByApplyingSelector:_cmd object:@(dateFormat)];
}

- (NSString *)name
{
  return nil;
}

- (FBControlCoreLogLevel)level
{
  return FBControlCoreLogLevelMultiple;
}

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Warc-performSelector-leaks"

- (id<ControlCoreLogger>)loggerByApplyingSelector:(SEL)selector
{
  NSMutableArray<id<ControlCoreLogger>> *loggers = [NSMutableArray arrayWithCapacity:self.loggers.count];
  for (id<ControlCoreLogger> logger in self.loggers) {
    [loggers addObject:[logger performSelector:selector]];
  }
  return [[self.class alloc] initWithLoggers:loggers];
}

- (id<ControlCoreLogger>)loggerByApplyingSelector:(SEL)selector object:(id)object
{
  NSMutableArray<id<ControlCoreLogger>> *loggers = [NSMutableArray arrayWithCapacity:self.loggers.count];
  for (id<ControlCoreLogger> logger in self.loggers) {
    [loggers addObject:[logger performSelector:selector withObject:object]];
  }
  return [[self.class alloc] initWithLoggers:loggers];
}

#pragma clang diagnostic pop

@end

@interface FBControlCoreLogger_Consumer : NSObject <ControlCoreLogger>

@property (nonatomic, readonly, strong) id<DataConsumer> consumer;
@property (nullable, nonatomic, readonly, strong) NSDateFormatter *dateFormatter;

@end

@implementation FBControlCoreLogger_Consumer

@synthesize name = _name;
@synthesize level = _level;

- (instancetype)initWithConsumer:(id<DataConsumer>)consumer name:(NSString *)name dateFormatter:(NSDateFormatter *)dateFormatter
{
  self = [super init];
  if (!self) {
    return nil;
  }

  _consumer = consumer;
  _name = name;
  _dateFormatter = dateFormatter;

  return self;
}

#pragma mark Protocol Implementation

- (id<ControlCoreLogger>)log:(NSString *)message
{
  message = [FBControlCoreLoggerFactory loggableStringLine:message];
  if (!message) {
    return self;
  }
  NSMutableString *string = [NSMutableString string];
  if (self.dateFormatter) {
    [string appendFormat:@"%@ ", [self.dateFormatter stringFromDate:NSDate.date]];
  }
  if (self.name) {
    [string appendFormat:@"[%@] ", self.name];
  }
  [string appendString:message];
  [string appendString:@"\n"];
  NSData *data = [string dataUsingEncoding:NSUTF8StringEncoding];
  @synchronized(self.consumer)
  {
    [self.consumer consumeData:data];
  }
  return self;
}

- (id<ControlCoreLogger>)info
{
  return [[self.class alloc] initWithConsumer:self.consumer name:self.name dateFormatter:self.dateFormatter];
}

- (id<ControlCoreLogger>)debug
{
  return [[self.class alloc] initWithConsumer:self.consumer name:self.name dateFormatter:self.dateFormatter];
}

- (id<ControlCoreLogger>)error
{
  return [[self.class alloc] initWithConsumer:self.consumer name:self.name dateFormatter:self.dateFormatter];
}

- (id<ControlCoreLogger>)withName:(NSString *)name
{
  return [[self.class alloc] initWithConsumer:self.consumer name:name dateFormatter:self.dateFormatter];
}

- (id<ControlCoreLogger>)withDateFormatEnabled:(BOOL)enabled __attribute__((no_sanitize("bool")))
{
  NSDateFormatter *dateFormatter = nil;
  if (enabled) {
    dateFormatter = [[NSDateFormatter alloc] init];
    [dateFormatter setDateFormat:@"yyyy-MM-dd HH:mm:ss.SSSZZZ"];
  }
  return [[self.class alloc] initWithConsumer:self.consumer name:self.name dateFormatter:dateFormatter];
}

@end

@implementation FBControlCoreLoggerFactory

#pragma mark Public

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wundeclared-selector"

+ (id<ControlCoreLogger>)osLoggerWithLevel:(FBControlCoreLogLevel)level
{
#if defined(__apple_build_version__)
  os_log_t client = os_log_create(LoggerSubsystem, "");
  return [[FBControlCoreLogger_OSLog alloc] initWithClient:client name:nil level:level];
#else
  return nil;
#endif
}

+ (BOOL)systemLoggerWillLogToStdErr
{
#if defined(__apple_build_version__)
  NSDictionary<NSString *, NSString *> *environment = NSProcessInfo.processInfo.environment;
  return environment[@"OS_ACTIVITY_DT_MODE"] || environment[@"ACTIVITY_LOG_STDERR"] || environment[@"CFLOG_FORCE_STDERR"];
#else
  return YES;
#endif
}

+ (id<ControlCoreLogger>)systemLoggerWritingToStderr:(BOOL)writeToStdErr withDebugLogging:(BOOL)debugLogging;
{
  FBControlCoreLogLevel level = debugLogging ? FBControlCoreLogLevelDebug : FBControlCoreLogLevelInfo;
  id<ControlCoreLogger> systemLogger = [self osLoggerWithLevel:level] ?: [FBControlCoreLogger_NSLog new];

  if (!writeToStdErr) {
    return systemLogger;
  }

  // If the system logger will log to stderr in the current build environment or runtime
  // don't bother adding a logger that will additionally log to stderr.
  if (FBControlCoreLoggerFactory.systemLoggerWillLogToStdErr) {
    return systemLogger;
  }

  return [self compositeLoggerWithLoggers:@[
    systemLogger,
    [self loggerToFileDescriptor:STDERR_FILENO closeOnEndOfFile:NO],
          ]];
}

#pragma clang diagnostic pop

+ (FBCompositeLogger *)compositeLoggerWithLoggers:(NSArray<id<ControlCoreLogger>> *)loggers
{
  return [[FBCompositeLogger alloc] initWithLoggers:loggers];
}

+ (id<ControlCoreLogger>)loggerToConsumer:(id<DataConsumer>)consumer
{
  return [[FBControlCoreLogger_Consumer alloc] initWithConsumer:consumer name:nil dateFormatter:nil];
}

+ (id<ControlCoreLogger>)loggerToFileDescriptor:(int)fileDescriptor closeOnEndOfFile:(BOOL)closeOnEndOfFile
{
  id<DataConsumer> consumer = [FileWriter syncWriterWithFileDescriptor:fileDescriptor closeOnEndOfFile:closeOnEndOfFile];
  return [[FBControlCoreLogger_Consumer alloc] initWithConsumer:consumer name:nil dateFormatter:nil];
}

+ (NSString *)loggableStringLine:(NSString *)string
{
  if (!string) {
    return nil;
  }
  string = [string stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
  if (string.length == 0) {
    return nil;
  }
  return string;
}

@end
