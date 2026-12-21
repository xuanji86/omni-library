// AppKit and libmpv render API v2. All window, player and OpenGL operations
// run on the main thread. Decoder callbacks receive only an opaque reader.
#import <AppKit/AppKit.h>
#import <OpenGL/gl3.h>
#import <dlfcn.h>

typedef struct {
  int type;
  void *data;
} Param;
typedef struct {
  int id, error;
  uint64_t userdata;
  void *data;
} Event;
typedef struct {
  void *cookie;
  int64_t (*read)(void *, char *, uint64_t);
  int64_t (*seek)(void *, int64_t);
  int64_t (*size)(void *);
  void (*close)(void *);
  void (*cancel)(void *);
} Stream;
typedef struct {
  void *(*create)(void);
  int (*set_option_string)(void *, const char *, const char *);
  int (*initialize)(void *);
  int (*command_async)(void *, uint64_t, const char **);
  char *(*get_property_string)(void *, const char *);
  void (*free)(void *);
  Event *(*wait_event)(void *, double);
  void (*terminate_destroy)(void *);
  int (*stream_cb_add_ro)(void *, const char *, void *,
                          int (*)(void *, char *, Stream *));
  int (*render_context_create)(void **, void *, Param *);
  void (*render_context_set_update_callback)(void *, void (*)(void *), void *);
  int (*render_context_render)(void *, Param *);
  void (*render_context_free)(void *);
} API;
static API api;
static void *player, *renderer;
static BOOL ready, ended, failed;
static unsigned frames;
static NSString *pendingSeek;
static CFAbsoluteTime trackChanged;

static NSOpenGLView *surface;

static void *proc(void *__attribute__((unused)) unused, const char *name) {
  return dlsym(RTLD_DEFAULT, name);
}
static void draw(void) {
  if (!surface || !renderer || !surface.window)
    return;
  NSOpenGLContext *gl = surface.openGLContext;
  [gl makeCurrentContext];
  NSRect size = [surface convertRectToBacking:surface.bounds];
  struct {
    int fbo, w, h, format;
  } dest = {0, (int)size.size.width, (int)size.size.height, 0};
  int flip = 1, block = 0;
  Param args[] = {{3, &dest}, {4, &flip}, {12, &block}, {0, NULL}};
  if (api.render_context_render(renderer, args) >= 0)
    frames++;
  [gl flushBuffer];
  [NSOpenGLContext clearCurrentContext];
}
static void update(void *__attribute__((unused)) unused) {
  dispatch_async(dispatch_get_main_queue(), ^{
    draw();
  });
}

void omni_video_close(void) {
  if (renderer) {
    [surface.openGLContext makeCurrentContext];
    api.render_context_set_update_callback(renderer, NULL, NULL);
    api.render_context_free(renderer);
    renderer = NULL;
    [NSOpenGLContext clearCurrentContext];
  }
  pendingSeek = nil;
  [surface removeFromSuperview];
  surface = nil;
  if (player) {
    api.terminate_destroy(player);
    player = NULL;
  }
}
// Measure from the bottom of the content area. A full-size AppKit
// content view can extend behind the title bar while WebKit does not.
void omni_video_resize(double x, double bottom, double w, double h) {
  if (!surface)
    return;
  NSView *view = surface.superview;
  CGFloat origin = view.isFlipped ? NSHeight(view.bounds) - bottom - h : bottom;
  surface.frame = NSMakeRect(x, origin, w, h);
  [surface.openGLContext update];
  draw();
}
void omni_video_open_window(void *win, void *lib, void *reader,
                            int (*open_cb)(void *, char *, Stream *), double x,
                            double y, double w, double h, double start,
                            int *status) {
  *status = 1;
  if (![NSThread isMainThread] || !win || player)
    return;
#define LOAD(fn)                                                               \
  if (!(api.fn = dlsym(lib, "mpv_" #fn)))                                      \
  return
  LOAD(create);
  LOAD(set_option_string);
  LOAD(initialize);
  LOAD(command_async);
  LOAD(get_property_string);
  LOAD(free);
  LOAD(wait_event);
  LOAD(terminate_destroy);
  LOAD(render_context_create);
  LOAD(render_context_set_update_callback);
  LOAD(render_context_render);
  LOAD(render_context_free);
  LOAD(stream_cb_add_ro);
#undef LOAD
  ready = ended = failed = NO;
  frames = 0;
  pendingSeek = nil;
  trackChanged = 0;
  player = api.create();
  if (!player)
    return;
  *status = 2;
  const char *options[][2] = {{"vo", "libmpv"},
                              {"config", "no"},
                              {"hwdec", "auto-safe"},
                              {"hr-seek-framedrop", "no"},
                              {"keep-open", "yes"},
                              {"idle", "yes"},
                              {"terminal", "no"},
                              {"audio-file-auto", "no"},
                              {"sub-auto", "no"},
                              {"access-references", "no"},
                              {"resume-playback", "no"},
                              {"save-position-on-quit", "no"},
                              {"input-default-bindings", "no"},
                              {"cache", "no"},
                              {"watch-later-options", ""},
                              {"demuxer-max-bytes", "67108864"}};
  for (size_t i = 0; i < sizeof(options) / sizeof(*options); i++) {
    if (api.set_option_string(player, options[i][0], options[i][1]) < 0) {
      *status = 20 + (int)i;
      return;
    }
  }
  if (start > 0)
    api.set_option_string(player, "start", [@(start).stringValue UTF8String]);
  if (api.initialize(player) < 0)
    return;
  *status = 3;
  if (api.stream_cb_add_ro(player, "omnistream", reader, open_cb) < 0)
    return;
  NSOpenGLPixelFormatAttribute attrs[] = {NSOpenGLPFAOpenGLProfile,
                                          NSOpenGLProfileVersion3_2Core,
                                          NSOpenGLPFAAccelerated,
                                          NSOpenGLPFADoubleBuffer,
                                          NSOpenGLPFAColorSize,
                                          24,
                                          0};
  NSOpenGLPixelFormat *format =
      [[NSOpenGLPixelFormat alloc] initWithAttributes:attrs];
  surface = [[NSOpenGLView alloc] initWithFrame:NSMakeRect(0, 0, w, h)
                                    pixelFormat:format];
  if (!surface.openGLContext)
    return;
  surface.wantsBestResolutionOpenGLSurface = YES;
  NSWindow *window = (__bridge NSWindow *)win;
  [window.contentView addSubview:surface
                      positioned:NSWindowAbove
                      relativeTo:nil];
  omni_video_resize(x, y, w, h);
  [surface.openGLContext makeCurrentContext];
  struct {
    void *(*get)(void *, const char *);
    void *context;
  } init = {proc, NULL};
  Param params[] = {{1, "opengl"}, {2, &init}, {0, NULL}};
  *status = 4;
  int rc = api.render_context_create(&renderer, player, params);
  [NSOpenGLContext clearCurrentContext];
  if (rc < 0)
    return;
  api.render_context_set_update_callback(renderer, update, NULL);
  const char *args[] = {"loadfile", "omnistream://media", "replace", NULL};
  *status = api.command_async(player, 1, args) < 0 ? 5 : 0;
}
int omni_video_command(const char *cmd, const char *key, const char *value) {
  if (!player)
    return -1;
  // Selecting a different audio stream initiates an internal demuxer seek.
  // A simultaneous exact seek can lose HEVC references on VideoToolbox.
  // Coalesce overlapping seeks until mpv reports the new stream is ready.
  if (!strcmp(cmd, "set") && !strcmp(key, "aid"))
    trackChanged = CFAbsoluteTimeGetCurrent();
  if (!strcmp(cmd, "seek") && trackChanged > 0) {
    pendingSeek = [NSString stringWithUTF8String:key];
    return 0;
  }
  const char *args[] = {cmd, key, value, NULL};
  return player ? api.command_async(player, 2, args) : -1;
}
int omni_subtitle(const char *path,const char *title,bool select) {
  const char *args[]={"sub-add",path,select?"select":"auto",title,NULL};
  return player ? api.command_async(player,3,args) : -1;
}
static NSString *property(NSString *key) {
  char *s = api.get_property_string(player, key.UTF8String);
  if (!s)
    return @"";
  NSString *str = [NSString stringWithUTF8String:s];
  api.free(s);
  return str ?: @"";
}
bool omni_is_playing(void) {
  return player && ready && !failed && !ended &&
         [property(@"pause") isEqual:@"no"] &&
         ![property(@"eof-reached") isEqual:@"yes"];
}
char *omni_video_info(void) {
  if (!player)
    return NULL;
  for (int i = 0; i < 128; i++) {
    Event *ev = api.wait_event(player, 0);
    if (!ev || !ev->id)
      break;
    if (ev->id == 8)
      ready = YES;
    if (ev->id == 1 || (ev->id == 5 && ev->userdata == 1 && ev->error < 0))
      failed = YES;
    if (ev->id == 7) {
      if (!ready || !ev->data || *(int *)ev->data == 4)
        failed = YES;
      else
        ended = YES;
    }
  }
  if (trackChanged > 0) {
    double elapsed = CFAbsoluteTimeGetCurrent() - trackChanged;
    if ((elapsed > .12 && ![property(@"seeking") isEqual:@"yes"]) ||
        elapsed > 1.5) {
      trackChanged = 0;
      if (pendingSeek) {
        omni_video_command("seek", pendingSeek.UTF8String, "absolute+exact");
        pendingSeek = nil;
      }
    }
  }
  NSMutableArray *tracks = [NSMutableArray array];
  int n = MIN(128, property(@"track-list/count").intValue);
  for (int i = 0; i < n; i++) {
    NSString *base = [NSString stringWithFormat:@"track-list/%d/", i];
    NSString *type = property([base stringByAppendingString:@"type"]);
    if (![type isEqual:@"audio"] && ![type isEqual:@"sub"])
      continue;
    [tracks addObject:@{
      @"type" : type,
      @"id" : property([base stringByAppendingString:@"id"]),
      @"lang" : property([base stringByAppendingString:@"lang"]),
      @"title" : property([base stringByAppendingString:@"title"]),
      @"codec" : property([base stringByAppendingString:@"codec"])
    }];
  }
  NSDictionary *info = @{
    @"ready" : @(ready),
    @"seeking" : @(pendingSeek != nil || [property(@"seeking") isEqual:@"yes"]),
    @"ended" : @(ended || [property(@"eof-reached") isEqual:@"yes"]),
    @"error" : @(failed),
    @"frames" : @(frames),
    @"paused" : @([property(@"pause") isEqual:@"yes"]),
    @"hw" : property(@"hwdec-current"),
    @"width" : @(property(@"width").intValue),
    @"height" : @(property(@"height").intValue),
    @"position" : @(property(@"time-pos").doubleValue),
    @"duration" : @(property(@"duration").doubleValue),
    @"volume" : @(property(@"volume").doubleValue),
    @"speed" : @(property(@"speed").doubleValue),
    @"delay" : @(property(@"sub-delay").doubleValue),
    @"aid" : property(@"aid"),
    @"sid" : property(@"sid"),
    @"tracks" : tracks
  };
  NSData *data = [NSJSONSerialization dataWithJSONObject:info
                                                 options:0
                                                   error:nil];
  return data ? strdup([[[NSString alloc] initWithData:data
                                              encoding:NSUTF8StringEncoding]
                    UTF8String])
              : NULL;
}
void omni_release_string(char *s) { free(s); }
void omni_watch_lock(void (*lock)(void)) {
  NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
  for (NSString *name in @[
         NSWorkspaceWillSleepNotification,
         NSWorkspaceSessionDidResignActiveNotification,
         NSWorkspaceScreensDidSleepNotification
       ]) {
    [center addObserverForName:name
                        object:nil
                         queue:NSOperationQueue.mainQueue
                    usingBlock:^(NSNotification *__attribute__((unused)) n) {
                      lock();
                    }];
  }
  [NSDistributedNotificationCenter.defaultCenter
      addObserverForName:@"com.apple.screenIsLocked"
                  object:nil
                   queue:NSOperationQueue.mainQueue
              usingBlock:^(NSNotification *__attribute__((unused)) n) {
                lock();
              }];
}

// Rust supplies only a verified, unreferenced managed file under Media/.
bool omni_trash_managed(const char *path) {
  @autoreleasepool {
    NSString *file = [NSString stringWithUTF8String:path];
    if (!file) return false;
    return [[NSFileManager defaultManager] trashItemAtURL:[NSURL fileURLWithPath:file]
                                        resultingItemURL:nil error:nil];
  }
}

// Only the current transport owns the global MediaPlayer commands. Keep the
// opaque handler tokens so clearing playback does not remove another handler.
#import <MediaPlayer/MediaPlayer.h>
typedef void (*MediaAction)(const char *, const char *, double);
static NSMutableArray *bindings;
static NSString *owner;
static void bindCommand(MPRemoteCommand *cmd, NSString *action, MediaAction emit) {
  cmd.enabled = YES;
  NSString *ticket = owner;
  id token = [cmd addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *event) {
    double pos = [event isKindOfClass:MPChangePlaybackPositionCommandEvent.class]
        ? ((MPChangePlaybackPositionCommandEvent *)event).positionTime : 0;
    emit(ticket.UTF8String, action.UTF8String, pos);
    return MPRemoteCommandHandlerStatusSuccess;
  }];
  [bindings addObject:@[cmd, token]];
}
void omni_now(const char *json, MediaAction emit) {
  NSDictionary *v = json ? [NSJSONSerialization JSONObjectWithData:[[NSString stringWithUTF8String:json] dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil] : nil;
  MPNowPlayingInfoCenter *info = MPNowPlayingInfoCenter.defaultCenter;
  MPRemoteCommandCenter *cmd = MPRemoteCommandCenter.sharedCommandCenter;
  if (![owner isEqual:v[@"ticket"]]) {
    for (NSArray *pair in bindings) {
      MPRemoteCommand *control = pair[0];
      [control removeTarget:pair[1]];
      control.enabled = NO;
    }
    bindings = nil;
    owner = [v[@"ticket"] copy];
    if (!owner) {
      info.playbackState = MPNowPlayingPlaybackStateStopped;
      info.nowPlayingInfo = nil;
      return;
    }
    bindings = [NSMutableArray array];
    bindCommand(cmd.playCommand, @"play", emit);
    bindCommand(cmd.pauseCommand, @"pause", emit);
    bindCommand(cmd.togglePlayPauseCommand, @"toggle", emit);
    bindCommand(cmd.stopCommand, @"stop", emit);
    bindCommand(cmd.changePlaybackPositionCommand, @"seek", emit);
    bindCommand(cmd.previousTrackCommand, @"previous", emit);
    bindCommand(cmd.nextTrackCommand, @"next", emit);
    cmd.skipBackwardCommand.preferredIntervals = @[@15];
    cmd.skipForwardCommand.preferredIntervals = @[@15];
    bindCommand(cmd.skipBackwardCommand, @"back", emit);
    bindCommand(cmd.skipForwardCommand, @"forward", emit);
  }
  cmd.previousTrackCommand.enabled = [v[@"previous"] boolValue];
  cmd.nextTrackCommand.enabled = [v[@"next"] boolValue];
  cmd.changePlaybackPositionCommand.enabled = cmd.skipBackwardCommand.enabled =
      cmd.skipForwardCommand.enabled = [v[@"duration"] doubleValue] > 0;
  info.nowPlayingInfo = @{
    MPMediaItemPropertyTitle:v[@"title"] ?: @"Omni Library",
    MPMediaItemPropertyArtist:v[@"artist"] ?: @"",
    MPNowPlayingInfoPropertyMediaType:@([v[@"video"] boolValue] ? MPNowPlayingInfoMediaTypeVideo : MPNowPlayingInfoMediaTypeAudio),
    MPMediaItemPropertyPlaybackDuration:v[@"duration"] ?: @0,
    MPNowPlayingInfoPropertyElapsedPlaybackTime:v[@"position"] ?: @0,
    MPNowPlayingInfoPropertyPlaybackRate:v[@"rate"] ?: @0
  };
  info.playbackState = [v[@"rate"] doubleValue] > 0 ? MPNowPlayingPlaybackStatePlaying : MPNowPlayingPlaybackStatePaused;
}
