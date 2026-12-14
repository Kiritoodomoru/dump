#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreImage/CoreImage.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreServices/CoreServices.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>

static double clamp01(double v) {
    if (!(v > 0.0)) return 0.0;
    if (v > 1.0) return 1.0;
    return v;
}

// ============================================================================
// ScreenCaptureKit Live Screen Capture (macOS 12.3+)
// ============================================================================

@interface DumpScreenCaptureDelegate : NSObject <SCStreamOutput, SCStreamDelegate>
@property (nonatomic, strong) SCStream *stream;
@property (nonatomic, strong) CIContext *ciContext;
@property (nonatomic, strong) dispatch_queue_t sampleQueue;
@property (nonatomic, assign) uint64_t sessionId;
@end

static pthread_mutex_t g_screen_lock = PTHREAD_MUTEX_INITIALIZER;
static DumpScreenCaptureDelegate *g_screen_delegate = nil;
static unsigned char *g_jpeg_buf = NULL;
static size_t g_jpeg_len = 0;
static int g_frame_w = 0;
static int g_frame_h = 0;
static uint64_t g_frame_seq = 0;
static uint64_t g_screen_session_id = 0;
static int g_screen_status = 0; // 0=idle, 1=starting, 2=running, -1=error/denied
static int g_left_mouse_down = 0;

// ============================================================================
// Floating Always-On-Top Remote Control Banner + Global ESC Kill-Switch
// ============================================================================

static NSPanel *g_remote_panel = nil;
static id g_global_esc_monitor = nil;
static id g_local_esc_monitor = nil;
static volatile int g_remote_emergency_stop = 0;
static volatile int g_remote_monitor_active = 0;

@interface DumpRemoteBannerTarget : NSObject
- (void)onStopClicked:(id)sender;
@end

static DumpRemoteBannerTarget *g_banner_target = nil;

static void dump_macos_hide_remote_banner_main(void) {
    @try {
        g_remote_monitor_active = 0;
        if (g_global_esc_monitor) {
            [NSEvent removeMonitor:g_global_esc_monitor];
            g_global_esc_monitor = nil;
        }
        if (g_local_esc_monitor) {
            [NSEvent removeMonitor:g_local_esc_monitor];
            g_local_esc_monitor = nil;
        }
        if (g_remote_panel) {
            [g_remote_panel orderOut:nil];
            g_remote_panel = nil;
        }
    } @catch (NSException *ex) {
        (void)ex;
    }
}

@implementation DumpRemoteBannerTarget
- (void)onStopClicked:(id)sender {
    (void)sender;
    g_remote_emergency_stop = 1;
    dump_macos_hide_remote_banner_main();
}
@end

void dump_macos_show_remote_banner(const char *peer_cstr) {
    NSString *peer = @"peer";
    @autoreleasepool {
        if (peer_cstr && peer_cstr[0]) {
            NSString *parsed = [NSString stringWithUTF8String:peer_cstr];
            if (parsed && parsed.length > 0) {
                peer = parsed;
            }
        }
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        @try {
            dump_macos_hide_remote_banner_main();
            g_remote_emergency_stop = 0;
            g_remote_monitor_active = 1;

            if (!g_banner_target) {
                g_banner_target = [[DumpRemoteBannerTarget alloc] init];
            }

            NSScreen *screen = [NSScreen mainScreen];
            NSRect vis = screen ? screen.visibleFrame : NSMakeRect(0, 0, 1280, 800);
            CGFloat w = 480.0;
            CGFloat h = 42.0;
            CGFloat x = vis.origin.x + (vis.size.width - w) * 0.5;
            CGFloat y = vis.origin.y + vis.size.height - h - 10.0;

            NSPanel *panel = [[NSPanel alloc]
                initWithContentRect:NSMakeRect(x, y, w, h)
                          styleMask:(NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel)
                            backing:NSBackingStoreBuffered
                              defer:NO];
            panel.releasedWhenClosed = NO;
            panel.level = NSStatusWindowLevel;
            panel.opaque = NO;
            panel.backgroundColor = [NSColor clearColor];
            panel.hasShadow = YES;
            panel.ignoresMouseEvents = NO;
            panel.hidesOnDeactivate = NO;
            panel.collectionBehavior =
                NSWindowCollectionBehaviorCanJoinAllSpaces |
                NSWindowCollectionBehaviorFullScreenAuxiliary |
                NSWindowCollectionBehaviorStationary;

            NSView *bg = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, w, h)];
            bg.wantsLayer = YES;
            bg.layer.backgroundColor = [[NSColor colorWithSRGBRed:0.72 green:0.09 blue:0.15 alpha:0.96] CGColor];
            bg.layer.cornerRadius = 21.0;
            bg.layer.borderWidth = 1.5;
            bg.layer.borderColor = [[NSColor colorWithSRGBRed:1.0 green:0.58 blue:0.62 alpha:0.95] CGColor];

            NSTextField *label = [NSTextField labelWithString:
                [NSString stringWithFormat:@"● @%@ REMOTE ACTIVE — Press ESC anywhere to stop", peer]];
            label.frame = NSMakeRect(16, 11, w - 104, 20);
            label.textColor = [NSColor whiteColor];
            label.font = [NSFont monospacedSystemFontOfSize:11.5 weight:NSFontWeightBold];
            label.lineBreakMode = NSLineBreakByTruncatingTail;
            [bg addSubview:label];

            NSButton *stopBtn = [NSButton buttonWithTitle:@"STOP"
                                                   target:g_banner_target
                                                   action:@selector(onStopClicked:)];
            stopBtn.frame = NSMakeRect(w - 78, 8, 66, 26);
            stopBtn.bezelStyle = NSBezelStyleRounded;
            stopBtn.wantsLayer = YES;
            [bg addSubview:stopBtn];

            panel.contentView = bg;
            [panel orderFrontRegardless];
            g_remote_panel = panel;

            // Global monitor catches physical ESC in ANY other app (Chrome, Finder, Terminal, etc.)
            g_global_esc_monitor = [NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskKeyDown
                                                                          handler:^(NSEvent *ev) {
                if (g_remote_monitor_active && ev.keyCode == 53) {
                    g_remote_emergency_stop = 1;
                    dispatch_async(dispatch_get_main_queue(), ^{
                        dump_macos_hide_remote_banner_main();
                    });
                }
            }];
            // Local monitor catches ESC when Dump itself is focused
            g_local_esc_monitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
                                                                        handler:^NSEvent *(NSEvent *ev) {
                if (g_remote_monitor_active && ev.keyCode == 53) {
                    g_remote_emergency_stop = 1;
                    dispatch_async(dispatch_get_main_queue(), ^{
                        dump_macos_hide_remote_banner_main();
                    });
                    return nil;
                }
                return ev;
            }];
        } @catch (NSException *ex) {
            (void)ex;
        }
    });
}

void dump_macos_hide_remote_banner(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        dump_macos_hide_remote_banner_main();
    });
}

int dump_macos_poll_emergency_stop(void) {
    if (g_remote_emergency_stop) {
        g_remote_emergency_stop = 0;
        return 1;
    }
    return 0;
}

@implementation DumpScreenCaptureDelegate

- (void)stream:(SCStream *)stream
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
        ofType:(SCStreamOutputType)type {
    (void)stream;
    if (type != SCStreamOutputTypeScreen) return;
    if (!sampleBuffer || !CMSampleBufferIsValid(sampleBuffer)) return;

    pthread_mutex_lock(&g_screen_lock);
    BOOL isCurrent = (g_screen_session_id == self.sessionId && g_screen_status != 0);
    pthread_mutex_unlock(&g_screen_lock);
    if (!isCurrent) return;

    @autoreleasepool {
        @try {
            // Skip non-complete (idle/blank/suspended) status buffers from ScreenCaptureKit.
            CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
            if (attachments && CFArrayGetCount(attachments) > 0) {
                NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(attachments, 0);
                NSNumber *statusNum = info[SCStreamFrameInfoStatus];
                if (statusNum && statusNum.integerValue != SCFrameStatusComplete) {
                    return;
                }
            }

            CVImageBufferRef pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer);
            if (!pixelBuffer) return;

            CIImage *ciImage = [CIImage imageWithCVPixelBuffer:pixelBuffer];
            if (!ciImage) return;
            CGRect extent = ciImage.extent;
            if (CGRectIsEmpty(extent) || CGRectIsInfinite(extent) ||
                extent.size.width <= 0 || extent.size.height <= 0) {
                return;
            }

            // Encode JPEG on the background sample queue using CoreImage/ImageIO (100% thread-safe,
            // avoids touching AppKit NSBitmapImageRep off the main thread).
            NSData *jpeg = nil;
            CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            if (cs) {
                NSDictionary *opts = @{
                    (__bridge NSString *)kCGImageDestinationLossyCompressionQuality: @(0.60)
                };
                jpeg = [self.ciContext JPEGRepresentationOfImage:ciImage
                                                      colorSpace:cs
                                                         options:opts];
                CGColorSpaceRelease(cs);
            }
            if (!jpeg || jpeg.length == 0) return;

            unsigned char *copy = (unsigned char *)malloc(jpeg.length);
            if (!copy) return;
            memcpy(copy, jpeg.bytes, jpeg.length);

            pthread_mutex_lock(&g_screen_lock);
            if (g_screen_session_id != self.sessionId || g_screen_status == 0) {
                pthread_mutex_unlock(&g_screen_lock);
                free(copy);
                return;
            }
            if (g_jpeg_buf) {
                free(g_jpeg_buf);
            }
            g_jpeg_buf = copy;
            g_jpeg_len = jpeg.length;
            g_frame_w = (int)extent.size.width;
            g_frame_h = (int)extent.size.height;
            g_frame_seq += 1;
            g_screen_status = 2;
            pthread_mutex_unlock(&g_screen_lock);
        } @catch (NSException *ex) {
            (void)ex;
        }
    }
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)stream;
    (void)error;
    pthread_mutex_lock(&g_screen_lock);
    if (g_screen_session_id == self.sessionId && g_screen_status != 0) {
        g_screen_status = -1;
    }
    pthread_mutex_unlock(&g_screen_lock);
}

@end

void dump_macos_screen_stop(void) {
    DumpScreenCaptureDelegate *toStop = nil;
    pthread_mutex_lock(&g_screen_lock);
    g_screen_session_id += 1;
    toStop = g_screen_delegate;
    g_screen_delegate = nil;
    g_screen_status = 0;
    if (g_jpeg_buf) {
        free(g_jpeg_buf);
        g_jpeg_buf = NULL;
    }
    g_jpeg_len = 0;
    g_frame_w = 0;
    g_frame_h = 0;
    pthread_mutex_unlock(&g_screen_lock);

    if (toStop && toStop.stream) {
        @try {
            SCStream *streamToStop = toStop.stream;
            toStop.stream = nil;
            NSError *remErr = nil;
            [streamToStop removeStreamOutput:toStop
                                        type:SCStreamOutputTypeScreen
                                       error:&remErr];
            // Retain both delegate and stream until ScreenCaptureKit finishes async teardown.
            [streamToStop stopCaptureWithCompletionHandler:^(NSError * _Nullable err) {
                (void)err;
                (void)toStop;
                (void)streamToStop;
            }];
        } @catch (NSException *ex) {
            (void)ex;
        }
    }
}

int dump_macos_screen_start(void) {
    if (!CGPreflightScreenCaptureAccess()) {
        CGRequestScreenCaptureAccess();
    }

    dump_macos_screen_stop();

    pthread_mutex_lock(&g_screen_lock);
    uint64_t my_session = ++g_screen_session_id;
    g_screen_status = 1;
    pthread_mutex_unlock(&g_screen_lock);

    if (NSClassFromString(@"SCShareableContent") != nil) {
        @try {
            [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                       onScreenWindowsOnly:YES
                                                         completionHandler:^(SCShareableContent * _Nullable content, NSError * _Nullable error) {
                @try {
                    if (error || !content || content.displays.count == 0) {
                        pthread_mutex_lock(&g_screen_lock);
                        if (g_screen_session_id == my_session) {
                            g_screen_status = -1;
                        }
                        pthread_mutex_unlock(&g_screen_lock);
                        return;
                    }

                    CGDirectDisplayID mainId = CGMainDisplayID();
                    SCDisplay *target = content.displays.firstObject;
                    for (SCDisplay *d in content.displays) {
                        if (d.displayID == mainId) {
                            target = d;
                            break;
                        }
                    }
                    if (!target) {
                        pthread_mutex_lock(&g_screen_lock);
                        if (g_screen_session_id == my_session) {
                            g_screen_status = -1;
                        }
                        pthread_mutex_unlock(&g_screen_lock);
                        return;
                    }

                    SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:target excludingWindows:@[]];
                    SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];

                    double dw = (double)target.width;
                    double dh = (double)target.height;
                    double scale = 1.0;
                    if (dw > 1280.0) scale = 1280.0 / dw;
                    if (dh * scale > 720.0) scale = 720.0 / dh;
                    size_t outW = (size_t)((int)(dw * scale) & ~1);
                    size_t outH = (size_t)((int)(dh * scale) & ~1);
                    if (outW < 320) outW = 640;
                    if (outH < 180) outH = 360;

                    cfg.width = outW;
                    cfg.height = outH;
                    cfg.minimumFrameInterval = CMTimeMake(1, 15);
                    cfg.pixelFormat = kCVPixelFormatType_32BGRA;
                    cfg.showsCursor = YES;
                    cfg.queueDepth = 3;

                    DumpScreenCaptureDelegate *del = [[DumpScreenCaptureDelegate alloc] init];
                    del.ciContext = [CIContext contextWithOptions:nil];
                    del.sampleQueue = dispatch_queue_create("app.dump.screen.sample", DISPATCH_QUEUE_SERIAL);
                    del.sessionId = my_session;

                    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:del];
                    NSError *addErr = nil;
                    BOOL added = [stream addStreamOutput:del
                                                    type:SCStreamOutputTypeScreen
                                      sampleHandlerQueue:del.sampleQueue
                                                   error:&addErr];
                    if (!added || addErr) {
                        pthread_mutex_lock(&g_screen_lock);
                        if (g_screen_session_id == my_session) {
                            g_screen_status = -1;
                        }
                        pthread_mutex_unlock(&g_screen_lock);
                        return;
                    }

                    del.stream = stream;
                    pthread_mutex_lock(&g_screen_lock);
                    if (g_screen_session_id != my_session || g_screen_status == 0) {
                        // Stopped or superseded before async setup finished
                        pthread_mutex_unlock(&g_screen_lock);
                        NSError *remErr = nil;
                        [stream removeStreamOutput:del type:SCStreamOutputTypeScreen error:&remErr];
                        del.stream = nil;
                        return;
                    }
                    g_screen_delegate = del;
                    pthread_mutex_unlock(&g_screen_lock);

                    [stream startCaptureWithCompletionHandler:^(NSError * _Nullable startErr) {
                        pthread_mutex_lock(&g_screen_lock);
                        if (g_screen_session_id == my_session) {
                            if (startErr) {
                                g_screen_status = -1;
                            } else if (g_screen_status == 1) {
                                g_screen_status = 2;
                            }
                        }
                        pthread_mutex_unlock(&g_screen_lock);
                    }];
                } @catch (NSException *ex) {
                    (void)ex;
                    pthread_mutex_lock(&g_screen_lock);
                    if (g_screen_session_id == my_session) {
                        g_screen_status = -1;
                    }
                    pthread_mutex_unlock(&g_screen_lock);
                }
            }];
            return 1;
        } @catch (NSException *ex) {
            (void)ex;
        }
    }

    pthread_mutex_lock(&g_screen_lock);
    if (g_screen_session_id == my_session) {
        g_screen_status = -1;
    }
    pthread_mutex_unlock(&g_screen_lock);
    return -1;
}

int dump_macos_screen_status(void) {
    pthread_mutex_lock(&g_screen_lock);
    int st = g_screen_status;
    pthread_mutex_unlock(&g_screen_lock);
    return st;
}

int dump_macos_screen_poll(
    uint64_t last_seq,
    uint64_t *out_seq,
    unsigned char **out_buf,
    size_t *out_len,
    int *out_w,
    int *out_h
) {
    pthread_mutex_lock(&g_screen_lock);
    if (!g_jpeg_buf || g_jpeg_len == 0 || g_frame_seq <= last_seq) {
        int st = g_screen_status;
        pthread_mutex_unlock(&g_screen_lock);
        return (st < 0) ? -1 : 0;
    }
    unsigned char *copy = (unsigned char *)malloc(g_jpeg_len);
    if (!copy) {
        pthread_mutex_unlock(&g_screen_lock);
        return 0;
    }
    memcpy(copy, g_jpeg_buf, g_jpeg_len);
    *out_buf = copy;
    *out_len = g_jpeg_len;
    *out_seq = g_frame_seq;
    *out_w = g_frame_w;
    *out_h = g_frame_h;
    pthread_mutex_unlock(&g_screen_lock);
    return 1;
}

void dump_macos_free_buf(unsigned char *ptr) {
    if (ptr) free(ptr);
}

// ============================================================================
// macOS Consensual Remote Control (CoreGraphics CGEvent + Accessibility)
// ============================================================================

int dump_macos_check_accessibility(int prompt) {
    NSDictionary *opts = @{ (__bridge NSString *)kAXTrustedCheckOptionPrompt: @(prompt != 0) };
    Boolean trusted = AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)opts);
    return trusted ? 1 : 0;
}

// action: 0=move, 1=down, 2=up, 3=click, 4=dblclick, 5=scroll, 6=swipe
// button: 0=left, 1=right, 2=middle
int dump_macos_inject_mouse(
    int action,
    double nx,
    double ny,
    int button,
    double dx,
    double dy,
    double end_nx,
    double end_ny
) {
    if (!AXIsProcessTrusted()) return -1;

    CGRect bounds = CGDisplayBounds(CGMainDisplayID());
    if (bounds.size.width <= 0.0 || bounds.size.height <= 0.0) return 0;
    CGPoint pt = CGPointMake(
        bounds.origin.x + clamp01(nx) * bounds.size.width,
        bounds.origin.y + clamp01(ny) * bounds.size.height
    );

    CGMouseButton cgBtn = kCGMouseButtonLeft;
    CGEventType downType = kCGEventLeftMouseDown;
    CGEventType upType = kCGEventLeftMouseUp;
    CGEventType dragType = kCGEventLeftMouseDragged;
    if (button == 1) {
        cgBtn = kCGMouseButtonRight;
        downType = kCGEventRightMouseDown;
        upType = kCGEventRightMouseUp;
        dragType = kCGEventRightMouseDragged;
    } else if (button == 2) {
        cgBtn = kCGMouseButtonCenter;
        downType = kCGEventOtherMouseDown;
        upType = kCGEventOtherMouseUp;
        dragType = kCGEventOtherMouseDragged;
    }

    if (action == 0) {
        CGEventType moveType = g_left_mouse_down ? kCGEventLeftMouseDragged : kCGEventMouseMoved;
        CGEventRef ev = CGEventCreateMouseEvent(NULL, moveType, pt, kCGMouseButtonLeft);
        if (ev) {
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev);
        }
        return 1;
    }
    if (action == 1) {
        if (button == 0) g_left_mouse_down = 1;
        CGEventRef ev = CGEventCreateMouseEvent(NULL, downType, pt, cgBtn);
        if (ev) {
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev);
        }
        return 1;
    }
    if (action == 2) {
        if (button == 0) g_left_mouse_down = 0;
        CGEventRef ev = CGEventCreateMouseEvent(NULL, upType, pt, cgBtn);
        if (ev) {
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev);
        }
        return 1;
    }
    if (action == 3 || action == 4) {
        int clicks = (action == 4) ? 2 : 1;
        CGEventRef mv = CGEventCreateMouseEvent(NULL, kCGEventMouseMoved, pt, kCGMouseButtonLeft);
        if (mv) {
            CGEventPost(kCGHIDEventTap, mv);
            CFRelease(mv);
        }
        for (int c = 1; c <= clicks; c++) {
            CGEventRef d = CGEventCreateMouseEvent(NULL, downType, pt, cgBtn);
            CGEventRef u = CGEventCreateMouseEvent(NULL, upType, pt, cgBtn);
            if (d) {
                CGEventSetIntegerValueField(d, kCGMouseEventClickState, c);
                CGEventPost(kCGHIDEventTap, d);
                CFRelease(d);
            }
            if (u) {
                CGEventSetIntegerValueField(u, kCGMouseEventClickState, c);
                CGEventPost(kCGHIDEventTap, u);
                CFRelease(u);
            }
        }
        g_left_mouse_down = 0;
        return 1;
    }
    if (action == 5) {
        CGEventRef mv = CGEventCreateMouseEvent(NULL, kCGEventMouseMoved, pt, kCGMouseButtonLeft);
        if (mv) {
            CGEventPost(kCGHIDEventTap, mv);
            CFRelease(mv);
        }
        int32_t wheelY = (int32_t)(-dy);
        int32_t wheelX = (int32_t)(-dx);
        CGEventRef sc = CGEventCreateScrollWheelEvent(NULL, kCGScrollEventUnitPixel, 2, wheelY, wheelX);
        if (sc) {
            CGEventPost(kCGHIDEventTap, sc);
            CFRelease(sc);
        }
        return 1;
    }
    if (action == 6) {
        CGPoint endPt = CGPointMake(
            bounds.origin.x + clamp01(end_nx) * bounds.size.width,
            bounds.origin.y + clamp01(end_ny) * bounds.size.height
        );
        CGEventRef d = CGEventCreateMouseEvent(NULL, downType, pt, cgBtn);
        if (d) { CGEventPost(kCGHIDEventTap, d); CFRelease(d); }
        const int steps = 8;
        for (int i = 1; i <= steps; i++) {
            double t = (double)i / (double)steps;
            CGPoint p = CGPointMake(pt.x + (endPt.x - pt.x) * t, pt.y + (endPt.y - pt.y) * t);
            CGEventRef dr = CGEventCreateMouseEvent(NULL, dragType, p, cgBtn);
            if (dr) { CGEventPost(kCGHIDEventTap, dr); CFRelease(dr); }
            usleep(12000);
        }
        CGEventRef u = CGEventCreateMouseEvent(NULL, upType, endPt, cgBtn);
        if (u) { CGEventPost(kCGHIDEventTap, u); CFRelease(u); }
        g_left_mouse_down = 0;
        return 1;
    }

    return 0;
}

static int map_dom_key_to_macos_vk(const char *k) {
    if (!k || !k[0]) return -1;
    if (strcmp(k, "Enter") == 0) return 36;
    if (strcmp(k, "Tab") == 0) return 48;
    if (strcmp(k, " ") == 0 || strcmp(k, "Space") == 0) return 49;
    if (strcmp(k, "Backspace") == 0) return 51;
    if (strcmp(k, "Escape") == 0) return 53;
    if (strcmp(k, "Delete") == 0) return 117;
    if (strcmp(k, "ArrowLeft") == 0) return 123;
    if (strcmp(k, "ArrowRight") == 0) return 124;
    if (strcmp(k, "ArrowDown") == 0) return 125;
    if (strcmp(k, "ArrowUp") == 0) return 126;
    if (strcmp(k, "Home") == 0) return 115;
    if (strcmp(k, "End") == 0) return 119;
    if (strcmp(k, "PageUp") == 0) return 116;
    if (strcmp(k, "PageDown") == 0) return 121;
    if (strcmp(k, "F1") == 0) return 122;
    if (strcmp(k, "F2") == 0) return 120;
    if (strcmp(k, "F3") == 0) return 99;
    if (strcmp(k, "F4") == 0) return 118;
    if (strcmp(k, "F5") == 0) return 96;
    if (strcmp(k, "F6") == 0) return 97;
    if (strcmp(k, "F7") == 0) return 98;
    if (strcmp(k, "F8") == 0) return 100;
    if (strcmp(k, "F9") == 0) return 101;
    if (strcmp(k, "F10") == 0) return 109;
    if (strcmp(k, "F11") == 0) return 103;
    if (strcmp(k, "F12") == 0) return 111;
    if (strlen(k) == 1) {
        char c = k[0];
        if (c >= 'A' && c <= 'Z') c = (char)(c - 'A' + 'a');
        switch (c) {
            case 'a': return 0; case 's': return 1; case 'd': return 2; case 'f': return 3;
            case 'h': return 4; case 'g': return 5; case 'z': return 6; case 'x': return 7;
            case 'c': return 8; case 'v': return 9; case 'b': return 11; case 'q': return 12;
            case 'w': return 13; case 'e': return 14; case 'r': return 15; case 'y': return 16;
            case 't': return 17; case '1': return 18; case '2': return 19; case '3': return 20;
            case '4': return 21; case '6': return 22; case '5': return 23; case '=': return 24;
            case '9': return 25; case '7': return 26; case '-': return 27; case '8': return 28;
            case '0': return 29; case ']': return 30; case 'o': return 31; case 'u': return 32;
            case '[': return 33; case 'i': return 34; case 'p': return 35; case 'l': return 37;
            case 'j': return 38; case '\'': return 39; case 'k': return 40; case ';': return 41;
            case '\\': return 42; case ',': return 43; case '/': return 44; case 'n': return 45;
            case 'm': return 46; case '.': return 47; case '`': return 50;
            default: return -1;
        }
    }
    return -1;
}

// action: 0=down, 1=up, 2=press, 3=text
int dump_macos_inject_key(
    int action,
    const char *key_cstr,
    const char *text_cstr,
    int ctrl,
    int alt,
    int shift,
    int meta
) {
    if (!AXIsProcessTrusted()) return -1;

    CGEventFlags flags = 0;
    if (ctrl) flags |= kCGEventFlagMaskControl;
    if (alt) flags |= kCGEventFlagMaskAlternate;
    if (shift) flags |= kCGEventFlagMaskShift;
    if (meta) flags |= kCGEventFlagMaskCommand;

    if (action == 3 && text_cstr && text_cstr[0]) {
        @autoreleasepool {
            NSString *str = [NSString stringWithUTF8String:text_cstr];
            if (!str || str.length == 0) return 0;
            NSUInteger len = str.length;
            for (NSUInteger i = 0; i < len; i++) {
                UniChar ch = [str characterAtIndex:i];
                CGEventRef down = CGEventCreateKeyboardEvent(NULL, 0, true);
                CGEventRef up = CGEventCreateKeyboardEvent(NULL, 0, false);
                if (down) {
                    CGEventKeyboardSetUnicodeString(down, 1, &ch);
                    CGEventPost(kCGHIDEventTap, down);
                    CFRelease(down);
                }
                if (up) {
                    CGEventKeyboardSetUnicodeString(up, 1, &ch);
                    CGEventPost(kCGHIDEventTap, up);
                    CFRelease(up);
                }
            }
        }
        return 1;
    }

    int vk = map_dom_key_to_macos_vk(key_cstr);
    if (vk >= 0) {
        if (action == 0 || action == 2) {
            CGEventRef down = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)vk, true);
            if (down) {
                if (flags) CGEventSetFlags(down, flags);
                CGEventPost(kCGHIDEventTap, down);
                CFRelease(down);
            }
        }
        if (action == 1 || action == 2) {
            CGEventRef up = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)vk, false);
            if (up) {
                if (flags) CGEventSetFlags(up, flags);
                CGEventPost(kCGHIDEventTap, up);
                CFRelease(up);
            }
        }
        return 1;
    }

    // Fallback: printable character via Unicode string (only on key down / press)
    if ((action == 0 || action == 2) && key_cstr && key_cstr[0] && !ctrl && !meta) {
        @autoreleasepool {
            NSString *str = [NSString stringWithUTF8String:key_cstr];
            if (str && str.length == 1) {
                UniChar ch = [str characterAtIndex:0];
                CGEventRef down = CGEventCreateKeyboardEvent(NULL, 0, true);
                CGEventRef up = CGEventCreateKeyboardEvent(NULL, 0, false);
                if (down) {
                    CGEventKeyboardSetUnicodeString(down, 1, &ch);
                    CGEventPost(kCGHIDEventTap, down);
                    CFRelease(down);
                }
                if (up) {
                    CGEventKeyboardSetUnicodeString(up, 1, &ch);
                    CGEventPost(kCGHIDEventTap, up);
                    CFRelease(up);
                }
                return 1;
            }
        }
    }

    return 0;
}

static NSData *dump_macos_build_icns_from_png512(NSData *pngData) {
    if (!pngData || pngData.length == 0 || pngData.length > 16 * 1024 * 1024) return nil;
    uint32_t pngLen = (uint32_t)pngData.length;
    uint32_t chunkLen = 8u + pngLen;
    // Pack both ic09 (512x512) and ic14 (256x256@2x) so Finder, Launchpad/Apps,
    // Spotlight, and Dock render full-resolution retina icons everywhere.
    uint32_t totalLen = 8u + chunkLen * 2u;
    NSMutableData *icns = [NSMutableData dataWithCapacity:totalLen];
    if (!icns) return nil;

    uint32_t totalBE = CFSwapInt32HostToBig(totalLen);
    uint32_t chunkBE = CFSwapInt32HostToBig(chunkLen);

    [icns appendBytes:"icns" length:4];
    [icns appendBytes:&totalBE length:4];

    [icns appendBytes:"ic09" length:4];
    [icns appendBytes:&chunkBE length:4];
    [icns appendData:pngData];

    [icns appendBytes:"ic14" length:4];
    [icns appendBytes:&chunkBE length:4];
    [icns appendData:pngData];

    return icns;
}

static dispatch_queue_t g_icon_queue = nil;
static NSData *g_last_bundle_icon_data = nil;

void dump_macos_set_dock_icon(const unsigned char *png_bytes, size_t len) {
    if (!png_bytes || len == 0) return;
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:png_bytes length:len];
        if (!data) return;

        // 1. Update running Dock and Cmd+Tab switcher icon immediately on the main thread.
        dispatch_async(dispatch_get_main_queue(), ^{
            @autoreleasepool {
                @try {
                    NSImage *img = [[NSImage alloc] initWithData:data];
                    if (img) {
                        [[NSApplication sharedApplication] setApplicationIconImage:img];
                    }
                } @catch (NSException *ex) {
                    (void)ex;
                }
            }
        });

        // 2. Persist the themed icon onto the .app bundle so Launchpad/Apps, Finder,
        //    Spotlight, and the closed-app Dock icon also follow the theme.
        static dispatch_once_t onceToken;
        dispatch_once(&onceToken, ^{
            g_icon_queue = dispatch_queue_create("app.dump.icon.persist", DISPATCH_QUEUE_SERIAL);
        });
        dispatch_async(g_icon_queue, ^{
            @autoreleasepool {
                @try {
                    NSString *bundlePath = [[NSBundle mainBundle] bundlePath];
                    if (!bundlePath || ![bundlePath.lowercaseString hasSuffix:@".app"]) {
                        return;
                    }
                    if (g_last_bundle_icon_data && [g_last_bundle_icon_data isEqualToData:data]) {
                        return;
                    }
                    NSImage *img = [[NSImage alloc] initWithData:data];
                    if (!img) return;

                    BOOL updated = [[NSWorkspace sharedWorkspace] setIcon:img
                                                                  forFile:bundlePath
                                                                  options:0];

                    // If the app bundle does not have a sealed _CodeSignature directory,
                    // also update Contents/Resources/icon.icns so macOS Launchpad/Apps
                    // IconServices never falls back to the baked-in default green icon.
                    NSFileManager *fm = [NSFileManager defaultManager];
                    NSString *codeSigPath = [bundlePath stringByAppendingPathComponent:@"Contents/_CodeSignature"];
                    NSString *icnsPath = [bundlePath stringByAppendingPathComponent:@"Contents/Resources/icon.icns"];
                    if (![fm fileExistsAtPath:codeSigPath] && [fm isWritableFileAtPath:icnsPath]) {
                        NSData *icnsData = dump_macos_build_icns_from_png512(data);
                        if (icnsData && [icnsData writeToFile:icnsPath atomically:YES]) {
                            updated = YES;
                        }
                    }

                    if (updated) {
                        g_last_bundle_icon_data = data;
                        utimes(bundlePath.fileSystemRepresentation, NULL);
                        [[NSWorkspace sharedWorkspace] noteFileSystemChanged:bundlePath];
                        NSURL *bundleURL = [NSURL fileURLWithPath:bundlePath];
                        if (bundleURL) {
                            LSRegisterURL((__bridge CFURLRef)bundleURL, true);
                        }
                    }
                } @catch (NSException *ex) {
                    (void)ex;
                }
            }
        });
    }
}

static dispatch_source_t g_ring_timer = nil;
static int g_ring_ticks = 0;

void dump_macos_stop_ringtone(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (g_ring_timer) {
            dispatch_source_cancel(g_ring_timer);
            g_ring_timer = nil;
        }
        g_ring_ticks = 0;
    });
}

void dump_macos_start_ringtone(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (g_ring_timer) {
            dispatch_source_cancel(g_ring_timer);
            g_ring_timer = nil;
        }
        g_ring_ticks = 0;
        dispatch_source_t timer = dispatch_source_create(
            DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue()
        );
        if (!timer) return;
        g_ring_timer = timer;
        dispatch_source_set_timer(
            timer,
            dispatch_time(DISPATCH_TIME_NOW, 0),
            (uint64_t)(1.8 * NSEC_PER_SEC),
            (uint64_t)(0.1 * NSEC_PER_SEC)
        );
        dispatch_source_set_event_handler(timer, ^{
            if (g_ring_ticks >= 26) {
                if (g_ring_timer == timer) {
                    dispatch_source_cancel(g_ring_timer);
                    g_ring_timer = nil;
                }
                return;
            }
            g_ring_ticks++;
            @autoreleasepool {
                NSSound *snd = [NSSound soundNamed:@"Glass"];
                if (!snd) snd = [NSSound soundNamed:@"Ping"];
                if (snd) {
                    [snd stop];
                    [snd play];
                }
            }
        });
        dispatch_resume(timer);
    });
}
