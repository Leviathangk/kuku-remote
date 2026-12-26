#import <AVFoundation/AVFoundation.h>
#import <AVKit/AVKit.h>
#import <CoreFoundation/CoreFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreImage/CoreImage.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <LocalAuthentication/LocalAuthentication.h>
#import <ReplayKit/ReplayKit.h>
#import <UIKit/UIKit.h>
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#include "../../plugins/tauri-plugin-kuku-ios/CSources/include/kuku_ios_ring.h"

/*
 * Commercial-grade iOS native bridge (`ios_bridge.m`) for `KuKu Remote` (`docs/08` §2.2, §4.3):
 * - Lock-free Shared App Group IPC (`group.com.kukuvm.remote`) with `KukuReplayKitBroadcastHandler`
 *   Broadcast Upload Extension + automatic in-app `RPScreenRecorder` fallback.
 * - Deterministic `> 3,000 ms` stale-heartbeat cutoff so Jetsam kills or Control Center stops
 *   transition `kuku_ios_is_capturing()` to `0` truthfully instead of hanging in "Sharing".
 * - `< 1 ms` cached `SPS/PPS(/VPS) + IDR` Annex-B delivery + `< 25 ms` Darwin-notified forced IDR
 *   re-encode when a controller reconnects while the iPhone/iPad screen is static.
 * - iOS 16+ `UIPasteboard.changeCount` + `hasStrings` + foreground gating so background/idle polls
 *   never trigger spurious system `"Allow Paste"` permission banners.
 * - Deadlock-free main-thread execution (`dispatch_async` + bounded semaphore waits; zero
 *   unbounded `dispatch_sync(main_queue)`) for `idleTimerDisabled`, pre-prepared Taptic Engine
 *   `UIImpactFeedbackGenerator`s, and `LAContext` FaceID/TouchID authentication.
 */

#define KUKU_IOS_INAPP_MAX_LONG_EDGE 1280u
#define KUKU_LIVE_H264_PACKET_MAGIC 0x34363248u

static os_unfair_lock gIosCaptureLock = OS_UNFAIR_LOCK_INIT;
static uint8_t *gIosRgbaBuf = NULL;
static size_t gIosRgbaCap = 0;
static uint32_t gIosWidth = 0;
static uint32_t gIosHeight = 0;
static uint32_t gIosSeq = 0;
static uint32_t gInAppCapturing = 0;
static uint64_t gInAppHeartbeatMs = 0;
static dispatch_source_t gInAppHeartbeatTimer = nil;

static os_unfair_lock gIosRingMapLock = OS_UNFAIR_LOCK_INIT;
static KukuRpSharedRegion *gSharedRingPtr = NULL;
static size_t gSharedRingLen = 0;
static uint64_t gLastRingOpenAttemptMs = 0;
static KukuRpSharedRegion *gFallbackLocalRing = NULL;

static os_unfair_lock gIosLoopbackLock = OS_UNFAIR_LOCK_INIT;
static int gIosLoopbackStarted = 0;
static int gIosLoopbackClientFd = -1;
static uint32_t gIosHintBitrateBps = 6000000u;
static uint32_t gIosHintMaxFps = 60u;
static uint32_t gIosHintPreferHevc = 0u;
static uint32_t gIosHintIdrReqSeq = 0u;
static uint32_t gIosHintStopReq = 0u;

static os_unfair_lock gIosClipboardLock = OS_UNFAIR_LOCK_INIT;
static NSInteger gLastPasteboardChangeCount = -1;
static NSInteger gObservedPasteboardChangeCount = -1;
static uint64_t gObservedPasteboardUpdatedAtMs = 0;
static BOOL gIosPasteboardObserversInstalled = NO;
static char *gCachedClipboardUtf8 = NULL;

static int gDesiredKeepScreenAwake = 0;
static int gDesiredHostBackgroundKeepalive = 0;

// MARK: - Deadlock-Free Main Thread Execution Helpers

static void kuku_run_on_main_async(dispatch_block_t block) {
    if (!block) return;
    // Always enqueue onto the next main-queue turn (never execute synchronously even when
    // `[NSThread isMainThread]` is YES). Synchronous Tauri commands execute inside `tao`'s iOS
    // `CFRunLoopObserver` (`handle_wakeup_transition`) while `AppState` is `State::InProgress`;
    // triggering UIKit orientation/status-bar/openURL delegates synchronously re-enters `tao`'s
    // `AppState` and panics on the next wakeup (`AppState previously failed a state transition`).
    dispatch_async(dispatch_get_main_queue(), ^{
        @autoreleasepool {
            block();
        }
    });
}

static BOOL kuku_run_on_main_bounded(uint64_t timeout_ms, dispatch_block_t block) {
    if (!block) return NO;
    if ([NSThread isMainThread]) {
        @autoreleasepool {
            block();
        }
        return YES;
    }
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_main_queue(), ^{
        @autoreleasepool {
            block();
        }
        dispatch_semaphore_signal(done);
    });
    dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)timeout_ms * (int64_t)NSEC_PER_MSEC);
    return dispatch_semaphore_wait(done, deadline) == 0 ? YES : NO;
}

static void kuku_post_darwin_notification(CFStringRef name) {
    if (!name) return;
    CFNotificationCenterRef center = CFNotificationCenterGetDarwinNotifyCenter();
    if (center) {
        CFNotificationCenterPostNotification(center, name, NULL, NULL, TRUE);
    }
}

// MARK: - Shared App Group Ring Mapping (`group.com.kukuvm.remote`) + `127.0.0.1:17589` Fallback

static NSArray<NSString *> *kuku_ios_extract_provisioned_app_groups(NSBundle *bundle) {
    if (!bundle) return @[];
    NSURL *provUrl = [bundle URLForResource:@"embedded" withExtension:@"mobileprovision"];
    if (!provUrl) return @[];
    NSData *raw = [NSData dataWithContentsOfURL:provUrl];
    if (!raw || raw.length < 64) return @[];
    NSData *startTag = [@"<plist" dataUsingEncoding:NSUTF8StringEncoding];
    NSData *endTag = [@"</plist>" dataUsingEncoding:NSUTF8StringEncoding];
    NSRange startRange = [raw rangeOfData:startTag options:0 range:NSMakeRange(0, raw.length)];
    if (startRange.location == NSNotFound) return @[];
    NSUInteger tailOffset = startRange.location;
    NSRange endRange = [raw rangeOfData:endTag
                                options:0
                                  range:NSMakeRange(tailOffset, raw.length - tailOffset)];
    if (endRange.location == NSNotFound) return @[];
    NSUInteger xmlLen = (endRange.location + endRange.length) - startRange.location;
    NSData *xmlData = [raw subdataWithRange:NSMakeRange(startRange.location, xmlLen)];
    id plist = [NSPropertyListSerialization propertyListWithData:xmlData
                                                         options:NSPropertyListImmutable
                                                          format:NULL
                                                           error:NULL];
    if (![plist isKindOfClass:[NSDictionary class]]) return @[];
    id ent = ((NSDictionary *)plist)[@"Entitlements"];
    if (![ent isKindOfClass:[NSDictionary class]]) return @[];
    id groups = ((NSDictionary *)ent)[@"com.apple.security.application-groups"];
    if (![groups isKindOfClass:[NSArray class]]) return @[];
    NSMutableArray<NSString *> *out = [NSMutableArray array];
    for (id item in (NSArray *)groups) {
        if ([item isKindOfClass:[NSString class]] && ((NSString *)item).length > 0) {
            [out addObject:(NSString *)item];
        }
    }
    return out;
}

static NSURL *kuku_ios_resolve_app_group_url(void) {
    NSBundle *mainBundle = [NSBundle mainBundle];
    NSFileManager *fm = [NSFileManager defaultManager];
    NSMutableArray<NSString *> *candidates = [NSMutableArray array];
    for (NSString *provGroup in kuku_ios_extract_provisioned_app_groups(mainBundle)) {
        if (![candidates containsObject:provGroup]) {
            [candidates addObject:provGroup];
        }
    }
    id altGroups = [mainBundle objectForInfoDictionaryKey:@"ALTAppGroups"];
    if ([altGroups isKindOfClass:[NSArray class]]) {
        for (id item in (NSArray *)altGroups) {
            if ([item isKindOfClass:[NSString class]] && ((NSString *)item).length > 0 &&
                ![candidates containsObject:(NSString *)item]) {
                [candidates addObject:(NSString *)item];
            }
        }
    }
    id customGroup = [mainBundle objectForInfoDictionaryKey:@"KukuAppGroupIdentifier"];
    if ([customGroup isKindOfClass:[NSString class]] && ((NSString *)customGroup).length > 0 &&
        ![candidates containsObject:(NSString *)customGroup]) {
        [candidates addObject:(NSString *)customGroup];
    }
    if (![candidates containsObject:@KUKU_RP_APP_GROUP_ID]) {
        [candidates addObject:@KUKU_RP_APP_GROUP_ID];
    }
    for (NSString *groupId in candidates) {
        NSURL *url = [fm containerURLForSecurityApplicationGroupIdentifier:groupId];
        if (url) {
            return url;
        }
    }
    return nil;
}

static NSString *kuku_ios_find_broadcast_extension_bundle_id(void) {
    NSURL *plugInsUrl = [[NSBundle mainBundle] builtInPlugInsURL];
    if (!plugInsUrl) {
        return nil;
    }
    NSFileManager *fm = [NSFileManager defaultManager];
    NSArray<NSURL *> *items = [fm contentsOfDirectoryAtURL:plugInsUrl
                                includingPropertiesForKeys:nil
                                                   options:NSDirectoryEnumerationSkipsHiddenFiles
                                                     error:nil];
    for (NSURL *url in items) {
        if (![url.pathExtension.lowercaseString isEqualToString:@"appex"]) {
            continue;
        }
        NSBundle *extBundle = [NSBundle bundleWithURL:url];
        NSDictionary *extDict = [extBundle objectForInfoDictionaryKey:@"NSExtension"];
        if (![extDict isKindOfClass:[NSDictionary class]]) {
            continue;
        }
        NSString *pointId = extDict[@"NSExtensionPointIdentifier"];
        if ([pointId isKindOfClass:[NSString class]] &&
            [pointId isEqualToString:@"com.apple.broadcast-services-upload"] &&
            extBundle.bundleIdentifier.length > 0) {
            return extBundle.bundleIdentifier;
        }
    }
    return nil;
}

static KukuRpSharedRegion *kuku_ios_shared_ring(void) {
    os_unfair_lock_lock(&gIosRingMapLock);
    if (gSharedRingPtr != NULL) {
        KukuRpSharedRegion *existing = gSharedRingPtr;
        os_unfair_lock_unlock(&gIosRingMapLock);
        return existing;
    }

    uint64_t now_ms = kuku_rp_monotonic_ms();
    if (gLastRingOpenAttemptMs != 0ULL && now_ms < gLastRingOpenAttemptMs + 2000ULL) {
        os_unfair_lock_unlock(&gIosRingMapLock);
        return NULL;
    }
    gLastRingOpenAttemptMs = now_ms;
    os_unfair_lock_unlock(&gIosRingMapLock);

    KukuRpSharedRegion *mapped = NULL;
    size_t region_len = sizeof(KukuRpSharedRegion);

    @autoreleasepool {
        NSURL *groupUrl = kuku_ios_resolve_app_group_url();
        if (groupUrl) {
            NSURL *cachesDir = [groupUrl URLByAppendingPathComponent:@"Library/Caches" isDirectory:YES];
            [[NSFileManager defaultManager] createDirectoryAtURL:cachesDir
                                     withIntermediateDirectories:YES
                                                      attributes:nil
                                                           error:nil];
            NSURL *ringUrl = [groupUrl URLByAppendingPathComponent:@KUKU_RP_RING_REL_PATH isDirectory:NO];
            const char *path = [ringUrl fileSystemRepresentation];
            if (path) {
                int fd = open(path, O_RDWR | O_CREAT, (mode_t)0600);
                if (fd >= 0) {
                    struct stat st;
                    BOOL sizeOk = NO;
                    if (fstat(fd, &st) == 0 && (size_t)st.st_size >= region_len) {
                        sizeOk = YES;
                    } else if (ftruncate(fd, (off_t)region_len) == 0) {
                        sizeOk = YES;
                    }
                    if (sizeOk) {
                        void *raw = mmap(NULL, region_len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
                        if (raw != MAP_FAILED && raw != NULL) {
                            mapped = (KukuRpSharedRegion *)raw;
                            kuku_rp_region_init(mapped);
                        }
                    }
                    close(fd);
                }
            }
        }
    }

    if (!mapped) {
        return NULL;
    }

    os_unfair_lock_lock(&gIosRingMapLock);
    if (gSharedRingPtr == NULL) {
        gSharedRingPtr = mapped;
        gSharedRingLen = region_len;
    } else {
        munmap((void *)mapped, region_len);
        mapped = gSharedRingPtr;
    }
    os_unfair_lock_unlock(&gIosRingMapLock);
    return mapped;
}

void kuku_ios_release_shared_ring(void) {
    os_unfair_lock_lock(&gIosRingMapLock);
    void *ptr = (void *)gSharedRingPtr;
    size_t len = gSharedRingLen;
    gSharedRingPtr = NULL;
    gSharedRingLen = 0;
    gLastRingOpenAttemptMs = 0;
    os_unfair_lock_unlock(&gIosRingMapLock);
    if (ptr && len > 0) {
        munmap(ptr, len);
    }
}

static KukuRpSharedRegion *kuku_ios_fallback_ring(void) {
    os_unfair_lock_lock(&gIosRingMapLock);
    if (gFallbackLocalRing == NULL) {
        KukuRpSharedRegion *alloced = (KukuRpSharedRegion *)calloc(1, sizeof(KukuRpSharedRegion));
        if (alloced) {
            kuku_rp_region_init(alloced);
            gFallbackLocalRing = alloced;
        }
    }
    KukuRpSharedRegion *ret = gFallbackLocalRing;
    os_unfair_lock_unlock(&gIosRingMapLock);
    return ret;
}

static KukuRpSharedRegion *kuku_ios_active_ring(uint64_t now_ms) {
    KukuRpSharedRegion *shared = kuku_ios_shared_ring();
    if (shared && kuku_rp_is_extension_alive(shared, now_ms)) {
        return shared;
    }
    os_unfair_lock_lock(&gIosRingMapLock);
    KukuRpSharedRegion *local = gFallbackLocalRing;
    os_unfair_lock_unlock(&gIosRingMapLock);
    if (local && kuku_rp_is_extension_alive(local, now_ms)) {
        return local;
    }
    return shared ? shared : local;
}

static int kuku_ios_write_all_fd(int fd, const void *buf, size_t len) {
    const uint8_t *p = (const uint8_t *)buf;
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = send(fd, p + sent, len - sent, 0);
        if (n < 0) {
            if (errno == EINTR) continue;
            return 0;
        }
        if (n == 0) return 0;
        sent += (size_t)n;
    }
    return 1;
}

static int kuku_ios_read_exact_fd(int fd, void *buf, size_t len) {
    uint8_t *p = (uint8_t *)buf;
    size_t got = 0;
    while (got < len) {
        ssize_t n = recv(fd, p + got, len - got, 0);
        if (n < 0) {
            if (errno == EINTR) continue;
            return 0;
        }
        if (n == 0) return 0;
        got += (size_t)n;
    }
    return 1;
}

static void kuku_ios_push_loopback_control_hints(void) {
    KukuRpLoopbackPktHeader hdr;
    int fd = -1;
    os_unfair_lock_lock(&gIosLoopbackLock);
    fd = gIosLoopbackClientFd;
    hdr.magic = KUKU_RP_LOOPBACK_MAGIC;
    hdr.pkt_type = KUKU_RP_PKT_CONTROL_HINTS;
    hdr.payload_len = 0u;
    hdr.arg0 = gIosHintStopReq;
    hdr.arg1 = gIosHintIdrReqSeq;
    hdr.arg2 = gIosHintBitrateBps;
    hdr.arg3 = gIosHintMaxFps;
    hdr.arg4 = gIosHintPreferHevc;
    gIosHintStopReq = 0u;
    os_unfair_lock_unlock(&gIosLoopbackLock);
    if (fd >= 0) {
        (void)kuku_ios_write_all_fd(fd, &hdr, sizeof(hdr));
    }
}

static void *kuku_ios_loopback_client_thread(void *arg) {
    int fd = (int)(intptr_t)arg;
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));

    KukuRpSharedRegion *localRing = kuku_ios_fallback_ring();
    if (!localRing) {
        close(fd);
        return NULL;
    }

    os_unfair_lock_lock(&gIosLoopbackLock);
    int prevFd = gIosLoopbackClientFd;
    gIosLoopbackClientFd = fd;
    gIosHintStopReq = 0u;
    os_unfair_lock_unlock(&gIosLoopbackLock);
    if (prevFd >= 0 && prevFd != fd) {
        close(prevFd);
    }

    kuku_ios_push_loopback_control_hints();

    size_t maxPayload = KUKU_RP_PREVIEW_NV12_CAP > KUKU_RP_SLOT_PAYLOAD_CAP
        ? (size_t)KUKU_RP_PREVIEW_NV12_CAP
        : (size_t)KUKU_RP_SLOT_PAYLOAD_CAP;
    uint8_t *payloadBuf = (uint8_t *)malloc(maxPayload);
    if (payloadBuf) {
        KukuRpLoopbackPktHeader hdr;
        while (kuku_ios_read_exact_fd(fd, &hdr, sizeof(hdr))) {
            if (hdr.magic != KUKU_RP_LOOPBACK_MAGIC || hdr.payload_len > maxPayload) {
                break;
            }
            if (hdr.payload_len > 0u && !kuku_ios_read_exact_fd(fd, payloadBuf, (size_t)hdr.payload_len)) {
                break;
            }
            uint64_t nowMs = kuku_rp_monotonic_ms();
            if (hdr.pkt_type == KUKU_RP_PKT_HEARTBEAT) {
                kuku_rp_set_state(localRing, hdr.arg0, nowMs);
            } else if (hdr.pkt_type == KUKU_RP_PKT_ANNEXB_FRAME && hdr.payload_len > 0u) {
                (void)kuku_rp_publish_annexb(
                    localRing,
                    payloadBuf,
                    hdr.payload_len,
                    hdr.arg0,
                    hdr.arg1,
                    hdr.arg2,
                    hdr.arg3,
                    hdr.arg4,
                    nowMs
                );
            } else if (hdr.pkt_type == KUKU_RP_PKT_PREVIEW_NV12 && hdr.payload_len > 0u) {
                uint32_t pw = hdr.arg0;
                uint32_t ph = hdr.arg1;
                uint32_t fullRange = hdr.arg2;
                size_t yStride = (size_t)hdr.arg3;
                size_t uvStride = (size_t)hdr.arg4;
                if (pw >= 2u && ph >= 2u && yStride >= (size_t)pw && uvStride >= (size_t)pw) {
                    size_t yBytes = yStride * (size_t)ph;
                    size_t uvBytes = uvStride * ((size_t)ph / 2u);
                    if (yBytes + uvBytes <= (size_t)hdr.payload_len) {
                        (void)kuku_rp_publish_preview_nv12(
                            localRing,
                            payloadBuf,
                            yStride,
                            payloadBuf + yBytes,
                            uvStride,
                            pw,
                            ph,
                            fullRange,
                            nowMs
                        );
                    }
                }
            }
        }
        free(payloadBuf);
    }

    int wasCurrent = 0;
    os_unfair_lock_lock(&gIosLoopbackLock);
    if (gIosLoopbackClientFd == fd) {
        gIosLoopbackClientFd = -1;
        wasCurrent = 1;
    }
    os_unfair_lock_unlock(&gIosLoopbackLock);
    if (wasCurrent) {
        kuku_rp_set_state(localRing, KUKU_RP_STATE_STOPPED, kuku_rp_monotonic_ms());
    }
    close(fd);
    return NULL;
}

static void *kuku_ios_loopback_accept_thread(void *arg) {
    int listenFd = (int)(intptr_t)arg;
    for (;;) {
        struct sockaddr_in peerAddr;
        socklen_t peerLen = sizeof(peerAddr);
        int clientFd = accept(listenFd, (struct sockaddr *)&peerAddr, &peerLen);
        if (clientFd < 0) {
            if (errno == EINTR) continue;
            usleep(100000);
            continue;
        }
        pthread_t th;
        if (pthread_create(&th, NULL, kuku_ios_loopback_client_thread, (void *)(intptr_t)clientFd) == 0) {
            pthread_detach(th);
        } else {
            close(clientFd);
        }
    }
    return NULL;
}

static void kuku_ios_ensure_loopback_bridge_started(void) {
    os_unfair_lock_lock(&gIosLoopbackLock);
    if (gIosLoopbackStarted) {
        os_unfair_lock_unlock(&gIosLoopbackLock);
        return;
    }
    int listenFd = socket(AF_INET, SOCK_STREAM, 0);
    if (listenFd < 0) {
        os_unfair_lock_unlock(&gIosLoopbackLock);
        return;
    }
    int one = 1;
    setsockopt(listenFd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    setsockopt(listenFd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_len = sizeof(addr);
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)KUKU_RP_LOOPBACK_PORT);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(listenFd, (struct sockaddr *)&addr, sizeof(addr)) != 0 || listen(listenFd, 4) != 0) {
        close(listenFd);
        os_unfair_lock_unlock(&gIosLoopbackLock);
        return;
    }
    pthread_t th;
    if (pthread_create(&th, NULL, kuku_ios_loopback_accept_thread, (void *)(intptr_t)listenFd) == 0) {
        pthread_detach(th);
        gIosLoopbackStarted = 1;
    } else {
        close(listenFd);
    }
    os_unfair_lock_unlock(&gIosLoopbackLock);
}

// MARK: - In-App `RPScreenRecorder` Delegate & Heartbeat Watchdog

static void kuku_ios_clear_inapp_capture_state(BOOL freeBuffer) {
    os_unfair_lock_lock(&gIosCaptureLock);
    __atomic_store_n(&gInAppCapturing, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&gInAppHeartbeatMs, 0ULL, __ATOMIC_RELEASE);
    if (gInAppHeartbeatTimer) {
        dispatch_source_cancel(gInAppHeartbeatTimer);
        gInAppHeartbeatTimer = nil;
    }
    if (freeBuffer && gIosRgbaBuf) {
        free(gIosRgbaBuf);
        gIosRgbaBuf = NULL;
        gIosRgbaCap = 0;
        gIosWidth = 0;
        gIosHeight = 0;
    }
    os_unfair_lock_unlock(&gIosCaptureLock);
}

@interface KukuIosRecorderDelegate : NSObject <RPScreenRecorderDelegate>
@end

@implementation KukuIosRecorderDelegate

- (void)screenRecorder:(RPScreenRecorder *)screenRecorder
    didStopRecordingWithPreviewViewController:(RPPreviewViewController *)previewViewController
                                        error:(NSError *)error {
    (void)screenRecorder;
    (void)previewViewController;
    (void)error;
    kuku_ios_clear_inapp_capture_state(NO);
}

- (void)screenRecorderDidChangeAvailability:(RPScreenRecorder *)screenRecorder {
    if (!screenRecorder || !screenRecorder.isAvailable) {
        kuku_ios_clear_inapp_capture_state(NO);
    }
}

@end

static KukuIosRecorderDelegate *kuku_ios_recorder_delegate(void) {
    static KukuIosRecorderDelegate *sDelegate = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        sDelegate = [[KukuIosRecorderDelegate alloc] init];
    });
    return sDelegate;
}

static void kuku_ios_start_inapp_heartbeat_timer(void) {
    static dispatch_queue_t sHbQueue = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        sHbQueue = dispatch_queue_create("com.kukuvm.remote.ios.inapp-hb", DISPATCH_QUEUE_SERIAL);
    });

    os_unfair_lock_lock(&gIosCaptureLock);
    if (gInAppHeartbeatTimer) {
        dispatch_source_cancel(gInAppHeartbeatTimer);
        gInAppHeartbeatTimer = nil;
    }
    dispatch_source_t timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, sHbQueue);
    if (timer) {
        dispatch_source_set_timer(
            timer,
            dispatch_time(DISPATCH_TIME_NOW, 500 * (int64_t)NSEC_PER_MSEC),
            500 * NSEC_PER_MSEC,
            50 * NSEC_PER_MSEC
        );
        dispatch_source_set_event_handler(timer, ^{
            if (__atomic_load_n(&gInAppCapturing, __ATOMIC_ACQUIRE) == 0u) {
                return;
            }
            dispatch_async(dispatch_get_main_queue(), ^{
                @autoreleasepool {
                    RPScreenRecorder *rec = [RPScreenRecorder sharedRecorder];
                    if (rec && rec.isRecording) {
                        __atomic_store_n(&gInAppHeartbeatMs, kuku_rp_monotonic_ms(), __ATOMIC_RELEASE);
                    } else if (__atomic_load_n(&gInAppCapturing, __ATOMIC_ACQUIRE) != 0u) {
                        kuku_ios_clear_inapp_capture_state(NO);
                    }
                }
            });
        });
        gInAppHeartbeatTimer = timer;
        dispatch_resume(timer);
    }
    os_unfair_lock_unlock(&gIosCaptureLock);
}

// MARK: - Capture & ReplayKit Shared Ring FFI

int kuku_ios_is_screen_capture_available(void) {
    __block int avail = 0;
    if (kuku_run_on_main_bounded(800, ^{
        RPScreenRecorder *rec = [RPScreenRecorder sharedRecorder];
        avail = (rec != nil && rec.isAvailable) ? 1 : 0;
    })) {
        return avail;
    }
    RPScreenRecorder *rec = [RPScreenRecorder sharedRecorder];
    return (rec != nil && rec.isAvailable) ? 1 : 0;
}

int kuku_ios_is_capturing(void) {
    kuku_ios_ensure_loopback_bridge_started();
    uint64_t now_ms = kuku_rp_monotonic_ms();

    /* 1. Out-of-process ReplayKit Broadcast Upload Extension (`> 3,000 ms` stale-heartbeat check). */
    KukuRpSharedRegion *reg = kuku_ios_active_ring(now_ms);
    if (reg && kuku_rp_is_extension_alive(reg, now_ms)) {
        return 1;
    }

    /* 2. In-app `RPScreenRecorder` fallback (`> 3,000 ms` stale-heartbeat check). */
    if (__atomic_load_n(&gInAppCapturing, __ATOMIC_ACQUIRE) != 0u) {
        uint64_t hb = __atomic_load_n(&gInAppHeartbeatMs, __ATOMIC_ACQUIRE);
        if (hb != 0ULL && (now_ms <= hb || (now_ms - hb) <= KUKU_RP_STALE_HEARTBEAT_MS)) {
            return 1;
        }
        kuku_ios_clear_inapp_capture_state(NO);
    }
    return 0;
}

void kuku_ios_request_keyframe(void) {
    KukuRpSharedRegion *shared = kuku_ios_shared_ring();
    if (shared) {
        (void)kuku_rp_request_idr(shared);
    }
    os_unfair_lock_lock(&gIosRingMapLock);
    KukuRpSharedRegion *local = gFallbackLocalRing;
    os_unfair_lock_unlock(&gIosRingMapLock);
    if (local) {
        (void)kuku_rp_request_idr(local);
    }
    os_unfair_lock_lock(&gIosLoopbackLock);
    gIosHintIdrReqSeq += 1u;
    if (gIosHintIdrReqSeq == 0u) gIosHintIdrReqSeq = 1u;
    os_unfair_lock_unlock(&gIosLoopbackLock);
    kuku_ios_push_loopback_control_hints();
    kuku_post_darwin_notification((__bridge CFStringRef)@KUKU_RP_DARWIN_NOTIFY_REQ_IDR);
}

void kuku_ios_set_video_stream_hints(uint32_t bitrate_bps, uint32_t max_fps, int prefer_hevc) {
    uint32_t hevcFlag = prefer_hevc ? 1u : 0u;
    os_unfair_lock_lock(&gIosLoopbackLock);
    gIosHintBitrateBps = bitrate_bps;
    gIosHintMaxFps = max_fps;
    gIosHintPreferHevc = hevcFlag;
    os_unfair_lock_unlock(&gIosLoopbackLock);

    KukuRpSharedRegion *shared = kuku_ios_shared_ring();
    if (shared) {
        kuku_rp_region_init(shared);
        __atomic_store_n(&shared->header.target_bitrate_bps, bitrate_bps, __ATOMIC_RELEASE);
        __atomic_store_n(&shared->header.target_max_fps, max_fps, __ATOMIC_RELEASE);
        __atomic_store_n(&shared->header.prefer_hevc, hevcFlag, __ATOMIC_RELEASE);
    }
    os_unfair_lock_lock(&gIosRingMapLock);
    KukuRpSharedRegion *local = gFallbackLocalRing;
    os_unfair_lock_unlock(&gIosRingMapLock);
    if (local) {
        kuku_rp_region_init(local);
        __atomic_store_n(&local->header.target_bitrate_bps, bitrate_bps, __ATOMIC_RELEASE);
        __atomic_store_n(&local->header.target_max_fps, max_fps, __ATOMIC_RELEASE);
        __atomic_store_n(&local->header.prefer_hevc, hevcFlag, __ATOMIC_RELEASE);
    }
    kuku_ios_push_loopback_control_hints();
}

static RPSystemBroadcastPickerView *sActiveBroadcastPicker = nil;

static UIWindow *kuku_ios_find_key_window_on_main(void) {
    UIApplication *app = [UIApplication sharedApplication];
    for (UIScene *scene in app.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) continue;
        UIWindowScene *ws = (UIWindowScene *)scene;
        for (UIWindow *win in ws.windows) {
            if (win.isKeyWindow) return win;
        }
        if (ws.windows.firstObject) {
            return ws.windows.firstObject;
        }
    }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    return app.keyWindow ?: app.windows.firstObject;
#pragma clang diagnostic pop
}

static UIButton *kuku_ios_find_button_in_view(UIView *root) {
    if (!root) return nil;
    for (UIView *sub in root.subviews) {
        if ([sub isKindOfClass:[UIButton class]]) {
            return (UIButton *)sub;
        }
        UIButton *nested = kuku_ios_find_button_in_view(sub);
        if (nested) {
            return nested;
        }
    }
    return nil;
}

void kuku_ios_present_broadcast_picker(const char *extension_bundle_id_utf8) {
    kuku_ios_ensure_loopback_bridge_started();
    NSString *extId = nil;
    if (extension_bundle_id_utf8 && extension_bundle_id_utf8[0] != '\0') {
        extId = [NSString stringWithUTF8String:extension_bundle_id_utf8];
    }
    if (!extId || extId.length == 0) {
        extId = kuku_ios_find_broadcast_extension_bundle_id();
    }
    kuku_run_on_main_async(^{
        if (sActiveBroadcastPicker && sActiveBroadcastPicker.superview) {
            [sActiveBroadcastPicker removeFromSuperview];
        }
        UIWindow *win = kuku_ios_find_key_window_on_main();
        UIView *hostView = win.rootViewController.view ?: win;
        CGRect pickerFrame = hostView
            ? CGRectMake(
                  CGRectGetMidX(hostView.bounds) - 22.0,
                  CGRectGetMidY(hostView.bounds) - 22.0,
                  44.0,
                  44.0
              )
            : CGRectMake(0.0, 0.0, 44.0, 44.0);
        RPSystemBroadcastPickerView *picker =
            [[RPSystemBroadcastPickerView alloc] initWithFrame:pickerFrame];
        picker.showsMicrophoneButton = NO;
        picker.alpha = 0.01f;
        picker.userInteractionEnabled = NO;
        picker.autoresizingMask =
            UIViewAutoresizingFlexibleLeftMargin | UIViewAutoresizingFlexibleRightMargin |
            UIViewAutoresizingFlexibleTopMargin | UIViewAutoresizingFlexibleBottomMargin;
        if (extId && extId.length > 0) {
            picker.preferredExtension = extId;
        }
        if (hostView) {
            [hostView addSubview:picker];
        }
        [picker setNeedsLayout];
        [picker layoutIfNeeded];
        // Retain `picker` across the async XPC presentation so ARC never deallocates the internal
        // broadcast picker controller before SpringBoard presents the ReplayKit sheet!
        sActiveBroadcastPicker = picker;
        UIButton *btn = kuku_ios_find_button_in_view(picker);
        if (btn) {
            UIControlEvents evs = btn.allControlEvents;
            if ((evs & UIControlEventTouchUpInside) != 0 || evs == 0) {
                [btn sendActionsForControlEvents:UIControlEventTouchUpInside];
            } else if ((evs & UIControlEventTouchDown) != 0) {
                [btn sendActionsForControlEvents:UIControlEventTouchDown];
            } else {
                [btn sendActionsForControlEvents:UIControlEventPrimaryActionTriggered];
            }
        }
        dispatch_after(
            dispatch_time(DISPATCH_TIME_NOW, 500 * (int64_t)NSEC_PER_MSEC),
            dispatch_get_main_queue(),
            ^{
                if (picker.superview) {
                    [picker removeFromSuperview];
                }
            }
        );
    });
}

uint32_t kuku_ios_latest_video_seq(void) {
    uint64_t now_ms = kuku_rp_monotonic_ms();
    KukuRpSharedRegion *reg = kuku_ios_active_ring(now_ms);
    if (reg && kuku_rp_is_extension_alive(reg, now_ms)) {
        return kuku_rp_latest_video_seq(reg);
    }
    return 0u;
}

int kuku_ios_take_video_frame(
    uint32_t after_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint16_t *out_rotation_deg,
    uint8_t *out_is_keyframe,
    uint8_t *out_is_hevc,
    uint8_t **out_ptr,
    size_t *out_len
) {
    if (!out_w || !out_h || !out_seq || !out_ptr || !out_len) {
        return 0;
    }
    *out_ptr = NULL;
    *out_len = 0;

    uint64_t now_ms = kuku_rp_monotonic_ms();
    KukuRpSharedRegion *reg = kuku_ios_active_ring(now_ms);
    if (!reg || !kuku_rp_is_extension_alive(reg, now_ms)) {
        return 0;
    }

    KukuRpSlotMeta meta;
    uint8_t *bytes = NULL;
    int triggered_idr = 0;
    int got = kuku_rp_read_next_annexb(reg, after_seq, &meta, &bytes, &triggered_idr);
    if (triggered_idr) {
        os_unfair_lock_lock(&gIosLoopbackLock);
        gIosHintIdrReqSeq += 1u;
        if (gIosHintIdrReqSeq == 0u) gIosHintIdrReqSeq = 1u;
        os_unfair_lock_unlock(&gIosLoopbackLock);
        kuku_ios_push_loopback_control_hints();
        kuku_post_darwin_notification((__bridge CFStringRef)@KUKU_RP_DARWIN_NOTIFY_REQ_IDR);
    }
    if (!got || !bytes || meta.payload_len == 0u) {
        if (bytes) free(bytes);
        return 0;
    }

    *out_w = meta.width;
    *out_h = meta.height;
    *out_seq = meta.seq;
    if (out_rotation_deg) *out_rotation_deg = (uint16_t)(meta.rotation_deg % 360u);
    if (out_is_keyframe) *out_is_keyframe = meta.is_keyframe ? 1u : 0u;
    if (out_is_hevc) *out_is_hevc = (meta.codec == KUKU_RP_CODEC_HEVC) ? 1u : 0u;
    *out_ptr = bytes;
    *out_len = (size_t)meta.payload_len;
    return 1;
}

uint32_t kuku_ios_latest_capture_seq(void) {
    uint64_t now_ms = kuku_rp_monotonic_ms();
    KukuRpSharedRegion *reg = kuku_ios_active_ring(now_ms);
    if (reg && kuku_rp_is_extension_alive(reg, now_ms)) {
        uint32_t pseq = kuku_rp_latest_preview_seq(reg);
        if (pseq > 0u) {
            return pseq;
        }
    }
    os_unfair_lock_lock(&gIosCaptureLock);
    uint32_t s = gIosSeq;
    os_unfair_lock_unlock(&gIosCaptureLock);
    return s;
}

static void kuku_ios_compute_bounded_dims(
    size_t src_w,
    size_t src_h,
    uint32_t *out_w,
    uint32_t *out_h
) {
    double w = (double)src_w;
    double h = (double)src_h;
    double long_edge = w > h ? w : h;
    if (long_edge > (double)KUKU_IOS_INAPP_MAX_LONG_EDGE) {
        double scale = (double)KUKU_IOS_INAPP_MAX_LONG_EDGE / long_edge;
        w *= scale;
        h *= scale;
    }
    uint32_t dw = ((uint32_t)(w + 0.5)) & ~1u;
    uint32_t dh = ((uint32_t)(h + 0.5)) & ~1u;
    if (dw < 16u) dw = 16u;
    if (dh < 16u) dh = 16u;
    *out_w = dw;
    *out_h = dh;
}

static uint32_t kuku_ios_extract_sample_orientation(CMSampleBufferRef sampleBuffer) {
    if (!sampleBuffer) {
        return 1u;
    }
    CFTypeRef raw = CMGetAttachment(sampleBuffer, (__bridge CFStringRef)RPVideoSampleOrientationKey, NULL);
    if (raw && CFGetTypeID(raw) == CFNumberGetTypeID()) {
        int32_t val = 1;
        if (CFNumberGetValue((CFNumberRef)raw, kCFNumberSInt32Type, &val) && val >= 1 && val <= 8) {
            return (uint32_t)val;
        }
    }
    return 1u;
}

static inline void kuku_ios_map_upright_to_source(
    uint32_t cg_orient,
    size_t ux,
    size_t uy,
    size_t src_w,
    size_t src_h,
    size_t *out_sx,
    size_t *out_sy
) {
    switch (cg_orient) {
        case 2u: // UpMirrored
            *out_sx = (src_w - 1u) - ux;
            *out_sy = uy;
            break;
        case 3u: // Down (180 deg)
            *out_sx = (src_w - 1u) - ux;
            *out_sy = (src_h - 1u) - uy;
            break;
        case 4u: // DownMirrored
            *out_sx = ux;
            *out_sy = (src_h - 1u) - uy;
            break;
        case 5u: // LeftMirrored
            *out_sx = uy;
            *out_sy = ux;
            break;
        case 6u: // Right (90 deg CW upright)
            *out_sx = uy;
            *out_sy = (src_h - 1u) - ux;
            break;
        case 7u: // RightMirrored
            *out_sx = (src_w - 1u) - uy;
            *out_sy = (src_h - 1u) - ux;
            break;
        case 8u: // Left (270 deg CW / 90 deg CCW upright)
            *out_sx = (src_w - 1u) - uy;
            *out_sy = ux;
            break;
        default: // 1u = Up
            *out_sx = ux;
            *out_sy = uy;
            break;
    }
}

static void kuku_ios_ingest_pixel_buffer(CVImageBufferRef img, uint32_t cg_orient) {
    if (!img) return;
    @autoreleasepool {
        if (CVPixelBufferLockBaseAddress(img, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
            return;
        }
        OSType fmt = CVPixelBufferGetPixelFormatType(img);
        size_t src_w = CVPixelBufferGetWidth(img);
        size_t src_h = CVPixelBufferGetHeight(img);
        if (src_w < 2 || src_h < 2) {
            CVPixelBufferUnlockBaseAddress(img, kCVPixelBufferLock_ReadOnly);
            return;
        }

        __atomic_store_n(&gInAppHeartbeatMs, kuku_rp_monotonic_ms(), __ATOMIC_RELEASE);

        if (cg_orient < 1u || cg_orient > 8u) {
            cg_orient = 1u;
        }
        BOOL swaps_axes = (cg_orient >= 5u && cg_orient <= 8u);
        size_t upright_w = swaps_axes ? src_h : src_w;
        size_t upright_h = swaps_axes ? src_w : src_h;

        uint32_t dst_w = 0;
        uint32_t dst_h = 0;
        kuku_ios_compute_bounded_dims(upright_w, upright_h, &dst_w, &dst_h);
        size_t needed = (size_t)dst_w * (size_t)dst_h * 4u;

        uint32_t ux_map[KUKU_IOS_INAPP_MAX_LONG_EDGE];
        uint32_t uy_map[KUKU_IOS_INAPP_MAX_LONG_EDGE];
        for (uint32_t x = 0; x < dst_w; x++) {
            size_t ux = ((size_t)x * upright_w) / (size_t)dst_w;
            if (ux >= upright_w) ux = upright_w - 1u;
            ux_map[x] = (uint32_t)ux;
        }
        for (uint32_t y = 0; y < dst_h; y++) {
            size_t uy = ((size_t)y * upright_h) / (size_t)dst_h;
            if (uy >= upright_h) uy = upright_h - 1u;
            uy_map[y] = (uint32_t)uy;
        }

        if (fmt == kCVPixelFormatType_32BGRA) {
            size_t bpr = CVPixelBufferGetBytesPerRow(img);
            const uint8_t *base = (const uint8_t *)CVPixelBufferGetBaseAddress(img);
            if (base) {
                os_unfair_lock_lock(&gIosCaptureLock);
                if (gIosRgbaCap < needed) {
                    uint8_t *nb = (uint8_t *)realloc(gIosRgbaBuf, needed);
                    if (nb) {
                        gIosRgbaBuf = nb;
                        gIosRgbaCap = needed;
                    }
                }
                if (gIosRgbaBuf && gIosRgbaCap >= needed) {
                    if (cg_orient == 1u && (size_t)dst_w == src_w && (size_t)dst_h == src_h) {
                        for (uint32_t y = 0; y < dst_h; y++) {
                            const uint32_t *srcRow = (const uint32_t *)(base + (size_t)y * bpr);
                            uint32_t *dstRow = (uint32_t *)(gIosRgbaBuf + (size_t)y * dst_w * 4u);
                            for (uint32_t x = 0; x < dst_w; x++) {
                                uint32_t px = srcRow[x];
                                dstRow[x] = ((px & 0x000000FFu) << 16)
                                    | (px & 0x0000FF00u)
                                    | ((px >> 16) & 0x000000FFu)
                                    | 0xFF000000u;
                            }
                        }
                    } else {
                        for (uint32_t y = 0; y < dst_h; y++) {
                            size_t uy = (size_t)uy_map[y];
                            uint32_t *dstRow = (uint32_t *)(gIosRgbaBuf + (size_t)y * dst_w * 4u);
                            for (uint32_t x = 0; x < dst_w; x++) {
                                size_t sx = 0;
                                size_t sy = 0;
                                kuku_ios_map_upright_to_source(
                                    cg_orient, (size_t)ux_map[x], uy, src_w, src_h, &sx, &sy
                                );
                                const uint32_t *srcRow = (const uint32_t *)(base + sy * bpr);
                                uint32_t px = srcRow[sx];
                                dstRow[x] = ((px & 0x000000FFu) << 16)
                                    | (px & 0x0000FF00u)
                                    | ((px >> 16) & 0x000000FFu)
                                    | 0xFF000000u;
                            }
                        }
                    }
                    gIosWidth = dst_w;
                    gIosHeight = dst_h;
                    gIosSeq += 1u;
                    if (gIosSeq == 0u) gIosSeq = 1u;
                }
                os_unfair_lock_unlock(&gIosCaptureLock);
            }
        } else if (
            fmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange ||
            fmt == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        ) {
            const uint8_t *yPlane = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(img, 0);
            const uint8_t *uvPlane = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(img, 1);
            size_t yStride = CVPixelBufferGetBytesPerRowOfPlane(img, 0);
            size_t uvStride = CVPixelBufferGetBytesPerRowOfPlane(img, 1);
            int fullRange = (fmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange) ? 1 : 0;
            size_t maxUvRow = (src_h >= 2u) ? ((src_h / 2u) - 1u) : 0u;
            size_t maxUvCol = (src_w >= 2u) ? ((src_w & ~(size_t)1u) - 2u) : 0u;
            if (yPlane && uvPlane) {
                os_unfair_lock_lock(&gIosCaptureLock);
                if (gIosRgbaCap < needed) {
                    uint8_t *nb = (uint8_t *)realloc(gIosRgbaBuf, needed);
                    if (nb) {
                        gIosRgbaBuf = nb;
                        gIosRgbaCap = needed;
                    }
                }
                if (gIosRgbaBuf && gIosRgbaCap >= needed) {
                    for (uint32_t y = 0; y < dst_h; y++) {
                        size_t uy = (size_t)uy_map[y];
                        uint8_t *dstRow = gIosRgbaBuf + (size_t)y * dst_w * 4u;
                        for (uint32_t x = 0; x < dst_w; x++) {
                            size_t sx = 0;
                            size_t sy = 0;
                            kuku_ios_map_upright_to_source(
                                cg_orient, (size_t)ux_map[x], uy, src_w, src_h, &sx, &sy
                            );
                            size_t uvRowIdx = (sy >> 1) <= maxUvRow ? (sy >> 1) : maxUvRow;
                            size_t uvIdx = (sx & ~(size_t)1u) <= maxUvCol ? (sx & ~(size_t)1u) : maxUvCol;
                            int32_t yy = (int32_t)yPlane[sy * yStride + sx];
                            const uint8_t *uvRow = uvPlane + uvRowIdx * uvStride;
                            int32_t cb = (int32_t)uvRow[uvIdx] - 128;
                            int32_t cr = (int32_t)uvRow[uvIdx + 1u] - 128;
                            int32_t c = fullRange ? (yy * 256) : ((yy - 16) * 298);
                            int32_t r = (c + 409 * cr + 128) >> 8;
                            int32_t g = (c - 100 * cb - 208 * cr + 128) >> 8;
                            int32_t b = (c + 516 * cb + 128) >> 8;
                            dstRow[x * 4u + 0u] = kuku_rp_clamp_u8(r);
                            dstRow[x * 4u + 1u] = kuku_rp_clamp_u8(g);
                            dstRow[x * 4u + 2u] = kuku_rp_clamp_u8(b);
                            dstRow[x * 4u + 3u] = 255u;
                        }
                    }
                    gIosWidth = dst_w;
                    gIosHeight = dst_h;
                    gIosSeq += 1u;
                    if (gIosSeq == 0u) gIosSeq = 1u;
                }
                os_unfair_lock_unlock(&gIosCaptureLock);
            }
        }
        CVPixelBufferUnlockBaseAddress(img, kCVPixelBufferLock_ReadOnly);
    }
}

int kuku_ios_start_screen_capture(void) {
    kuku_ios_ensure_loopback_bridge_started();
    if (kuku_ios_is_capturing()) {
        kuku_ios_request_keyframe();
        return 1;
    }

    // Always prefer the bundled system-wide ReplayKit Broadcast Upload Extension (`PlugIns/*.appex`)
    // — backed by App Group `MAP_SHARED` memory OR automatic `127.0.0.1:17589` loopback fallback when
    // Free Apple ID profiles strip App Groups — so controllers see the ENTIRE iOS screen (Home Screen
    // + all third-party apps) instead of in-app views only.
    NSString *extBundleId = kuku_ios_find_broadcast_extension_bundle_id();
    (void)kuku_ios_shared_ring();
    if (extBundleId) {
        kuku_ios_present_broadcast_picker([extBundleId UTF8String]);
        if ([NSThread isMainThread]) {
            // Never spin `CFRunLoopRunInMode(kCFRunLoopDefaultMode, ...)` on the main thread:
            // nested runloop pumps re-enter `tao`'s `CFRunLoopObserver` (`handle_wakeup_transition`)
            // while `AppState` is mid-transition.
            return kuku_ios_is_capturing();
        }
        uint64_t deadlineMs = kuku_rp_monotonic_ms() + 25000ULL;
        while (kuku_rp_monotonic_ms() < deadlineMs) {
            if (kuku_ios_is_capturing()) {
                return 1;
            }
            usleep(100000);
        }
        return kuku_ios_is_capturing();
    }

    __block int started = 0;
    __block int finished = 0;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);

    dispatch_block_t launchBlock = ^{
        @autoreleasepool {
            RPScreenRecorder *rec = [RPScreenRecorder sharedRecorder];
            if (!rec || !rec.isAvailable) {
                __atomic_store_n(&finished, 1, __ATOMIC_RELEASE);
                dispatch_semaphore_signal(sem);
                return;
            }
            rec.delegate = kuku_ios_recorder_delegate();
            rec.microphoneEnabled = NO;
            [rec startCaptureWithHandler:^(
                CMSampleBufferRef _Nonnull sampleBuffer,
                RPSampleBufferType bufferType,
                NSError * _Nullable error
            ) {
                if (error) {
                    kuku_ios_clear_inapp_capture_state(NO);
                    return;
                }
                if (bufferType != RPSampleBufferTypeVideo || !sampleBuffer) {
                    return;
                }
                if (!CMSampleBufferDataIsReady(sampleBuffer)) {
                    return;
                }
                CVImageBufferRef img = CMSampleBufferGetImageBuffer(sampleBuffer);
                uint32_t cg_orient = kuku_ios_extract_sample_orientation(sampleBuffer);
                kuku_ios_ingest_pixel_buffer(img, cg_orient);
            } completionHandler:^(NSError * _Nullable error) {
                if (!error) {
                    __atomic_store_n(&gInAppHeartbeatMs, kuku_rp_monotonic_ms(), __ATOMIC_RELEASE);
                    __atomic_store_n(&gInAppCapturing, 1u, __ATOMIC_RELEASE);
                    kuku_ios_start_inapp_heartbeat_timer();
                    started = 1;
                } else {
                    kuku_ios_clear_inapp_capture_state(NO);
                }
                __atomic_store_n(&finished, 1, __ATOMIC_RELEASE);
                dispatch_semaphore_signal(sem);
            }];
        }
    };

    if ([NSThread isMainThread]) {
        dispatch_async(dispatch_get_main_queue(), launchBlock);
        return kuku_ios_is_capturing();
    }

    dispatch_async(dispatch_get_main_queue(), launchBlock);
    dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 15000 * (int64_t)NSEC_PER_MSEC));
    return started;
}

void kuku_ios_stop_screen_capture(void) {
    KukuRpSharedRegion *shared = kuku_ios_shared_ring();
    if (shared) {
        kuku_rp_request_stop(shared);
    }
    os_unfair_lock_lock(&gIosRingMapLock);
    KukuRpSharedRegion *local = gFallbackLocalRing;
    os_unfair_lock_unlock(&gIosRingMapLock);
    if (local) {
        kuku_rp_request_stop(local);
        kuku_rp_set_state(local, KUKU_RP_STATE_STOPPED, kuku_rp_monotonic_ms());
    }
    os_unfair_lock_lock(&gIosLoopbackLock);
    gIosHintStopReq = 1u;
    os_unfair_lock_unlock(&gIosLoopbackLock);
    kuku_ios_push_loopback_control_hints();
    kuku_post_darwin_notification((__bridge CFStringRef)@KUKU_RP_DARWIN_NOTIFY_REQ_STOP);

    kuku_ios_clear_inapp_capture_state(YES);

    kuku_run_on_main_async(^{
        RPScreenRecorder *rec = [RPScreenRecorder sharedRecorder];
        if (rec && rec.isRecording) {
            [rec stopCaptureWithHandler:^(NSError * _Nullable error) {
                (void)error;
            }];
        }
    });
}

int kuku_ios_take_rgba_frame(
    uint32_t after_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t **out_ptr,
    size_t *out_len
) {
    if (!out_w || !out_h || !out_seq || !out_ptr || !out_len) {
        return 0;
    }
    *out_ptr = NULL;
    *out_len = 0;

    uint64_t now_ms = kuku_rp_monotonic_ms();
    KukuRpSharedRegion *reg = kuku_ios_active_ring(now_ms);
    if (reg && kuku_rp_is_extension_alive(reg, now_ms)) {
        if (after_seq == 0u) {
            (void)kuku_rp_request_idr(reg);
            os_unfair_lock_lock(&gIosLoopbackLock);
            gIosHintIdrReqSeq += 1u;
            if (gIosHintIdrReqSeq == 0u) gIosHintIdrReqSeq = 1u;
            os_unfair_lock_unlock(&gIosLoopbackLock);
            kuku_ios_push_loopback_control_hints();
            kuku_post_darwin_notification((__bridge CFStringRef)@KUKU_RP_DARWIN_NOTIFY_REQ_IDR);
        }
        if (kuku_rp_read_preview_rgba(reg, after_seq, out_w, out_h, out_seq, out_ptr, out_len)) {
            return 1;
        }
    }

    os_unfair_lock_lock(&gIosCaptureLock);
    if (!gIosRgbaBuf || gIosSeq == 0u || (after_seq != 0u && gIosSeq <= after_seq) ||
        gIosWidth == 0u || gIosHeight == 0u) {
        os_unfair_lock_unlock(&gIosCaptureLock);
        return 0;
    }
    size_t len = (size_t)gIosWidth * (size_t)gIosHeight * 4u;
    uint8_t *copy = (uint8_t *)malloc(len);
    if (!copy) {
        os_unfair_lock_unlock(&gIosCaptureLock);
        return 0;
    }
    memcpy(copy, gIosRgbaBuf, len);
    *out_w = gIosWidth;
    *out_h = gIosHeight;
    *out_seq = gIosSeq;
    *out_ptr = copy;
    *out_len = len;
    os_unfair_lock_unlock(&gIosCaptureLock);
    return 1;
}

void kuku_ios_free_buf(uint8_t *ptr) {
    if (ptr) free(ptr);
}

void kuku_ios_free_str(char *ptr) {
    if (ptr) free(ptr);
}

// MARK: - Audio Session, Device Identity, Clipboard & Lifecycle Hygiene

static void kuku_ios_register_lifecycle_observers_on_main(void);
static void kuku_ios_set_device_orientation_monitoring_on_main(BOOL active);
static void kuku_ios_on_device_orientation_did_change_on_main(void);
static void kuku_ios_reapply_display_state_on_main(void);
static BOOL kuku_ios_suppress_wk_input_accessory_on_main(void);
static BOOL kuku_ios_configure_webview_full_bleed_on_main(void);
static void kuku_ios_eval_js_on_main(NSString *js);
static void kuku_ios_schedule_webview_viewport_sync_on_main(BOOL dispatchResizeJs);

static int gPipDesiredEligible = 0;
static AVAudioPlayer *sSilentKeepalivePlayer = nil;

static NSData *kuku_ios_build_silent_wav_data(void) {
    static NSData *sWav = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        const uint32_t sampleRate = 8000u;
        const uint16_t numChannels = 1u;
        const uint16_t bitsPerSample = 16u;
        const uint32_t pcmBytes = sampleRate * (uint32_t)numChannels * ((uint32_t)bitsPerSample / 8u);
        const uint32_t totalBytes = 44u + pcmBytes;
        uint8_t *buf = (uint8_t *)calloc(1, (size_t)totalBytes);
        if (buf) {
            memcpy(buf + 0, "RIFF", 4);
            uint32_t riffChunkSize = totalBytes - 8u;
            memcpy(buf + 4, &riffChunkSize, 4);
            memcpy(buf + 8, "WAVEfmt ", 8);
            uint32_t fmtSize = 16u;
            uint16_t audioFmt = 1u;
            uint32_t byteRate = sampleRate * (uint32_t)numChannels * ((uint32_t)bitsPerSample / 8u);
            uint16_t blockAlign = numChannels * (bitsPerSample / 8u);
            memcpy(buf + 16, &fmtSize, 4);
            memcpy(buf + 20, &audioFmt, 2);
            memcpy(buf + 22, &numChannels, 2);
            memcpy(buf + 24, &sampleRate, 4);
            memcpy(buf + 28, &byteRate, 4);
            memcpy(buf + 32, &blockAlign, 2);
            memcpy(buf + 34, &bitsPerSample, 2);
            memcpy(buf + 36, "data", 4);
            memcpy(buf + 40, &pcmBytes, 4);
            sWav = [NSData dataWithBytesNoCopy:buf length:(NSUInteger)totalBytes freeWhenDone:YES];
        }
    });
    return sWav;
}

static void kuku_ios_sync_silent_host_keepalive_on_main(void);

static void kuku_ios_apply_audio_session_for_pip_locked(BOOL exclusiveForPip) {
    AVAudioSession *session = [AVAudioSession sharedInstance];
    NSError *err = nil;
    AVAudioSessionCategoryOptions opts =
        exclusiveForPip ? (AVAudioSessionCategoryOptions)0 : AVAudioSessionCategoryOptionMixWithOthers;
    if (exclusiveForPip) {
        [session setCategory:AVAudioSessionCategoryPlayback
                        mode:AVAudioSessionModeMoviePlayback
                     options:opts
                       error:&err];
    } else {
        [session setCategory:AVAudioSessionCategoryPlayback
                 withOptions:opts
                       error:&err];
    }
    [session setActive:YES error:&err];
}

static void kuku_ios_sync_silent_host_keepalive_on_main(void) {
    int wantKeepalive = __atomic_load_n(&gDesiredHostBackgroundKeepalive, __ATOMIC_ACQUIRE);
    if (wantKeepalive != 0) {
        BOOL wantExclusive = __atomic_load_n(&gPipDesiredEligible, __ATOMIC_ACQUIRE) != 0;
        kuku_ios_apply_audio_session_for_pip_locked(wantExclusive);
        if (!sSilentKeepalivePlayer) {
            NSData *wav = kuku_ios_build_silent_wav_data();
            if (wav) {
                NSError *err = nil;
                AVAudioPlayer *player = [[AVAudioPlayer alloc] initWithData:wav error:&err];
                if (player) {
                    player.numberOfLoops = -1;
                    player.volume = 0.0f;
                    [player prepareToPlay];
                    sSilentKeepalivePlayer = player;
                }
            }
        }
        if (sSilentKeepalivePlayer && !sSilentKeepalivePlayer.isPlaying) {
            [sSilentKeepalivePlayer play];
        }
    } else if (sSilentKeepalivePlayer && sSilentKeepalivePlayer.isPlaying) {
        [sSilentKeepalivePlayer stop];
    }
}

void kuku_ios_set_background_host_keepalive(int enabled) {
    int normalized = (enabled != 0) ? 1 : 0;
    __atomic_store_n(&gDesiredHostBackgroundKeepalive, normalized, __ATOMIC_RELEASE);
    if (normalized != 0) {
        kuku_ios_ensure_loopback_bridge_started();
    }
    kuku_run_on_main_async(^{
        kuku_ios_register_lifecycle_observers_on_main();
        kuku_ios_sync_silent_host_keepalive_on_main();
    });
}

void kuku_ios_configure_audio_session(void) {
    kuku_ios_ensure_loopback_bridge_started();
    kuku_run_on_main_async(^{
        BOOL wantExclusive = __atomic_load_n(&gPipDesiredEligible, __ATOMIC_ACQUIRE) != 0;
        kuku_ios_apply_audio_session_for_pip_locked(wantExclusive);
        kuku_ios_register_lifecycle_observers_on_main();
        kuku_ios_sync_silent_host_keepalive_on_main();
    });
}

char *kuku_ios_get_device_name(void) {
    __block char *out = NULL;
    if (!kuku_run_on_main_bounded(1000, ^{
        UIDevice *dev = [UIDevice currentDevice];
        NSString *name = dev.name;
        NSString *model = dev.model ?: @"iPhone";
        NSString *sysName = dev.systemName ?: @"iOS";
        NSString *sysVer = dev.systemVersion ?: @"";
        NSString *label = nil;
        if (name && name.length > 0 && ![name isEqualToString:@"iPhone"] && ![name isEqualToString:@"iPad"]) {
            label = sysVer.length > 0
                ? [NSString stringWithFormat:@"%@ (%@ %@)", name, sysName, sysVer]
                : name;
        } else {
            label = sysVer.length > 0
                ? [NSString stringWithFormat:@"%@ (%@ %@)", model, sysName, sysVer]
                : model;
        }
        const char *utf8 = [label UTF8String];
        if (utf8) {
            out = strdup(utf8);
        }
    })) {
        out = strdup("iPhone (iOS)");
    }
    return out;
}

static uint64_t kuku_ios_now_ms(void) {
    return (uint64_t)([[NSDate date] timeIntervalSince1970] * 1000.0);
}

static void kuku_ios_observe_pasteboard_metadata_on_main(void) {
    UIApplication *app = [UIApplication sharedApplication];
    if (app && app.applicationState != UIApplicationStateActive) {
        return;
    }
    UIPasteboard *pb = [UIPasteboard generalPasteboard];
    if (!pb) return;
    NSInteger cc = pb.changeCount;
    os_unfair_lock_lock(&gIosClipboardLock);
    if (gObservedPasteboardChangeCount < 0) {
        gObservedPasteboardChangeCount = cc;
        gObservedPasteboardUpdatedAtMs = 0;
    } else if (cc != gObservedPasteboardChangeCount) {
        gObservedPasteboardChangeCount = cc;
        gObservedPasteboardUpdatedAtMs = kuku_ios_now_ms();
    }
    os_unfair_lock_unlock(&gIosClipboardLock);
}

void kuku_ios_init_clipboard_observer(void) {
    kuku_run_on_main_async(^{
        if (gIosPasteboardObserversInstalled) {
            kuku_ios_observe_pasteboard_metadata_on_main();
            return;
        }
        gIosPasteboardObserversInstalled = YES;
        kuku_ios_observe_pasteboard_metadata_on_main();
        NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
        [nc addObserverForName:UIPasteboardChangedNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification *note) {
                        kuku_run_on_main_async(^{
                            kuku_ios_observe_pasteboard_metadata_on_main();
                        });
                    }];
        [nc addObserverForName:UIApplicationDidBecomeActiveNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification *note) {
                        kuku_run_on_main_async(^{
                            kuku_ios_observe_pasteboard_metadata_on_main();
                        });
                    }];
    });
}

void kuku_ios_get_clipboard_meta(
    uint64_t *out_seq,
    uint64_t *out_updated_at_ms,
    int *out_has_strings,
    int *out_is_cached
) {
    if (out_seq) *out_seq = 0;
    if (out_updated_at_ms) *out_updated_at_ms = 0;
    if (out_has_strings) *out_has_strings = 0;
    if (out_is_cached) *out_is_cached = 0;

    __block uint64_t seq = 0;
    __block uint64_t updatedAtMs = 0;
    __block int hasStrings = 0;
    __block int isCached = 0;

    BOOL ran = kuku_run_on_main_bounded(600, ^{
        UIApplication *app = [UIApplication sharedApplication];
        if (app && app.applicationState != UIApplicationStateActive) {
            os_unfair_lock_lock(&gIosClipboardLock);
            seq = (gObservedPasteboardChangeCount > 0) ? (uint64_t)gObservedPasteboardChangeCount : 0;
            updatedAtMs = gObservedPasteboardUpdatedAtMs;
            hasStrings = (gCachedClipboardUtf8 != NULL) ? 1 : 0;
            isCached = (gCachedClipboardUtf8 != NULL) ? 1 : 0;
            os_unfair_lock_unlock(&gIosClipboardLock);
            return;
        }
        kuku_ios_observe_pasteboard_metadata_on_main();
        UIPasteboard *pb = [UIPasteboard generalPasteboard];
        if (!pb) return;
        NSInteger cc = pb.changeCount;
        BOOL hs = pb.hasStrings;
        os_unfair_lock_lock(&gIosClipboardLock);
        seq = (cc > 0) ? (uint64_t)cc : 0;
        updatedAtMs = gObservedPasteboardUpdatedAtMs;
        hasStrings = hs ? 1 : 0;
        isCached = (cc == gLastPasteboardChangeCount) ? 1 : 0;
        os_unfair_lock_unlock(&gIosClipboardLock);
    });

    if (!ran) {
        os_unfair_lock_lock(&gIosClipboardLock);
        seq = (gObservedPasteboardChangeCount > 0) ? (uint64_t)gObservedPasteboardChangeCount : 0;
        updatedAtMs = gObservedPasteboardUpdatedAtMs;
        hasStrings = (gCachedClipboardUtf8 != NULL) ? 1 : 0;
        isCached = (gCachedClipboardUtf8 != NULL) ? 1 : 0;
        os_unfair_lock_unlock(&gIosClipboardLock);
    }

    if (out_seq) *out_seq = seq;
    if (out_updated_at_ms) *out_updated_at_ms = updatedAtMs;
    if (out_has_strings) *out_has_strings = hasStrings;
    if (out_is_cached) *out_is_cached = isCached;
}

static void kuku_ios_update_cached_clipboard_locked(NSInteger changeCount, const char *utf8_or_null) {
    gLastPasteboardChangeCount = changeCount;
    if (gObservedPasteboardChangeCount < 0) {
        gObservedPasteboardChangeCount = changeCount;
        gObservedPasteboardUpdatedAtMs = 0;
    } else if (changeCount != gObservedPasteboardChangeCount) {
        gObservedPasteboardChangeCount = changeCount;
        gObservedPasteboardUpdatedAtMs = kuku_ios_now_ms();
    }
    if (gCachedClipboardUtf8) {
        free(gCachedClipboardUtf8);
        gCachedClipboardUtf8 = NULL;
    }
    if (utf8_or_null && utf8_or_null[0] != '\0') {
        gCachedClipboardUtf8 = strdup(utf8_or_null);
    }
}

static char *kuku_ios_dup_cached_clipboard(void) {
    char *dup = NULL;
    os_unfair_lock_lock(&gIosClipboardLock);
    if (gCachedClipboardUtf8) {
        dup = strdup(gCachedClipboardUtf8);
    }
    os_unfair_lock_unlock(&gIosClipboardLock);
    return dup;
}

char *kuku_ios_get_clipboard(void) {
    __block char *out = NULL;
    BOOL ran = kuku_run_on_main_bounded(1000, ^{
        /*
         * iOS 16+ Pasteboard Privacy Hygiene:
         * 1. Never read `UIPasteboard.string` when backgrounded/inactive (avoids background paste
         *    denials and spurious system banners).
         * 2. Check lightweight metadata `changeCount` and `hasStrings` FIRST before touching
         *    `.string`. If `changeCount` matches `gLastPasteboardChangeCount`, return our cached
         *    copy with ZERO touches to `.string` so idle/periodic sync never prompts "Allow Paste"!
         */
        UIApplication *app = [UIApplication sharedApplication];
        if (app && app.applicationState != UIApplicationStateActive) {
            out = kuku_ios_dup_cached_clipboard();
            return;
        }

        UIPasteboard *pb = [UIPasteboard generalPasteboard];
        if (!pb) {
            return;
        }
        NSInteger cc = pb.changeCount;

        os_unfair_lock_lock(&gIosClipboardLock);
        if (cc == gLastPasteboardChangeCount) {
            if (gCachedClipboardUtf8) {
                out = strdup(gCachedClipboardUtf8);
            }
            os_unfair_lock_unlock(&gIosClipboardLock);
            return;
        }
        os_unfair_lock_unlock(&gIosClipboardLock);

        if (!pb.hasStrings) {
            os_unfair_lock_lock(&gIosClipboardLock);
            kuku_ios_update_cached_clipboard_locked(cc, NULL);
            os_unfair_lock_unlock(&gIosClipboardLock);
            return;
        }

        NSString *str = pb.string;
        const char *utf8 = (str && str.length > 0) ? [str UTF8String] : NULL;
        os_unfair_lock_lock(&gIosClipboardLock);
        kuku_ios_update_cached_clipboard_locked(cc, utf8);
        if (gCachedClipboardUtf8) {
            out = strdup(gCachedClipboardUtf8);
        }
        os_unfair_lock_unlock(&gIosClipboardLock);
    });

    if (!ran) {
        return kuku_ios_dup_cached_clipboard();
    }
    return out;
}

int kuku_ios_set_clipboard(const char *utf8) {
    if (!utf8) return 0;
    NSString *str = [NSString stringWithUTF8String:utf8];
    if (!str) return 0;
    NSString *strCopy = [str copy];

    os_unfair_lock_lock(&gIosClipboardLock);
    if (gCachedClipboardUtf8) {
        free(gCachedClipboardUtf8);
        gCachedClipboardUtf8 = NULL;
    }
    if (utf8[0] != '\0') {
        gCachedClipboardUtf8 = strdup(utf8);
    }
    os_unfair_lock_unlock(&gIosClipboardLock);

    dispatch_block_t writeBlock = ^{
        UIPasteboard *pb = [UIPasteboard generalPasteboard];
        if (pb) {
            pb.string = strCopy;
            NSInteger newCc = pb.changeCount;
            os_unfair_lock_lock(&gIosClipboardLock);
            gLastPasteboardChangeCount = newCc;
            gObservedPasteboardChangeCount = newCc;
            gObservedPasteboardUpdatedAtMs = kuku_ios_now_ms();
            os_unfair_lock_unlock(&gIosClipboardLock);
        }
    };

    if ([NSThread isMainThread]) {
        // Never mutate `UIPasteboard` synchronously inside `tao`'s `handle_wakeup_transition`:
        // setting `pb.string` posts synchronous main-thread pasteboard notifications while
        // `AppState` is `State::InProgress`. `strCopy` is an ARC-retained `NSString` copy.
        kuku_run_on_main_async(writeBlock);
    } else if (!kuku_run_on_main_bounded(800, writeBlock)) {
        kuku_run_on_main_async(writeBlock);
    }
    return 1;
}

int kuku_ios_open_external_url(const char *url_utf8) {
    if (!url_utf8) return 0;
    NSString *raw = [NSString stringWithUTF8String:url_utf8];
    if (!raw || raw.length == 0) return 0;
    NSURL *url = [NSURL URLWithString:raw];
    if (!url) return 0;
    kuku_run_on_main_async(^{
        UIApplication *app = [UIApplication sharedApplication];
        [app openURL:url options:@{} completionHandler:nil];
    });
    return 1;
}

// MARK: - Keep-Screen-Awake & Pre-Prepared Zero-Latency Haptics (Main Thread Strictly)

static UIImpactFeedbackGenerator *sHapticLight = nil;
static UIImpactFeedbackGenerator *sHapticMedium = nil;
static UIImpactFeedbackGenerator *sHapticRigid = nil;

static void kuku_ios_ensure_haptic_generators_on_main(void) {
    if (!sHapticLight) {
        sHapticLight = [[UIImpactFeedbackGenerator alloc] initWithStyle:UIImpactFeedbackStyleLight];
        [sHapticLight prepare];
    }
    if (!sHapticMedium) {
        sHapticMedium = [[UIImpactFeedbackGenerator alloc] initWithStyle:UIImpactFeedbackStyleMedium];
        [sHapticMedium prepare];
    }
    if (!sHapticRigid) {
        sHapticRigid = [[UIImpactFeedbackGenerator alloc] initWithStyle:UIImpactFeedbackStyleRigid];
        [sHapticRigid prepare];
    }
}

static void kuku_ios_register_lifecycle_observers_on_main(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        kuku_ios_set_device_orientation_monitoring_on_main(YES);
        NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
        [nc addObserverForName:UIDeviceOrientationDidChangeNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification *note) {
                        kuku_run_on_main_async(^{
                            kuku_ios_on_device_orientation_did_change_on_main();
                        });
                    }];
        [nc addObserverForName:UIApplicationDidBecomeActiveNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification *note) {
                        kuku_run_on_main_async(^{
                            kuku_ios_set_device_orientation_monitoring_on_main(YES);
                            int wantAwake = __atomic_load_n(&gDesiredKeepScreenAwake, __ATOMIC_ACQUIRE);
                            [UIApplication sharedApplication].idleTimerDisabled = (wantAwake != 0) ? YES : NO;
                            BOOL wantExclusive = __atomic_load_n(&gPipDesiredEligible, __ATOMIC_ACQUIRE) != 0;
                            kuku_ios_apply_audio_session_for_pip_locked(wantExclusive);
                            kuku_ios_sync_silent_host_keepalive_on_main();
                            if (sHapticLight) [sHapticLight prepare];
                            if (sHapticMedium) [sHapticMedium prepare];
                            if (sHapticRigid) [sHapticRigid prepare];
                            kuku_ios_reapply_display_state_on_main();
                        });
                    }];
        [nc addObserverForName:UIApplicationDidEnterBackgroundNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification *note) {
                        kuku_run_on_main_async(^{
                            kuku_ios_set_device_orientation_monitoring_on_main(NO);
                            kuku_ios_sync_silent_host_keepalive_on_main();
                        });
                    }];
        [nc addObserverForName:AVAudioSessionInterruptionNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(NSNotification *note) {
                        NSNumber *typeNum = note.userInfo[AVAudioSessionInterruptionTypeKey];
                        if (typeNum && [typeNum unsignedIntegerValue] == AVAudioSessionInterruptionTypeEnded) {
                            kuku_run_on_main_async(^{
                                kuku_ios_sync_silent_host_keepalive_on_main();
                            });
                        }
                    }];
        [nc addObserverForName:UIApplicationDidReceiveMemoryWarningNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification *note) {
                        if (__atomic_load_n(&gInAppCapturing, __ATOMIC_ACQUIRE) == 0u) {
                            os_unfair_lock_lock(&gIosCaptureLock);
                            if (__atomic_load_n(&gInAppCapturing, __ATOMIC_ACQUIRE) == 0u && gIosRgbaBuf) {
                                free(gIosRgbaBuf);
                                gIosRgbaBuf = NULL;
                                gIosRgbaCap = 0;
                                gIosWidth = 0;
                                gIosHeight = 0;
                            }
                            os_unfair_lock_unlock(&gIosCaptureLock);
                        }
                    }];
        [nc addObserverForName:UIKeyboardWillShowNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification *note) {
                        kuku_run_on_main_async(^{
                            (void)kuku_ios_suppress_wk_input_accessory_on_main();
                        });
                    }];
        if (!kuku_ios_suppress_wk_input_accessory_on_main()) {
            dispatch_after(
                dispatch_time(DISPATCH_TIME_NOW, 150 * (int64_t)NSEC_PER_MSEC),
                dispatch_get_main_queue(),
                ^{
                    if (!kuku_ios_suppress_wk_input_accessory_on_main()) {
                        dispatch_after(
                            dispatch_time(DISPATCH_TIME_NOW, 600 * (int64_t)NSEC_PER_MSEC),
                            dispatch_get_main_queue(),
                            ^{
                                (void)kuku_ios_suppress_wk_input_accessory_on_main();
                            }
                        );
                    }
                }
            );
        }
        void (^scheduleSettledFullBleed)(void) = ^{
            dispatch_after(
                dispatch_time(DISPATCH_TIME_NOW, 600 * (int64_t)NSEC_PER_MSEC),
                dispatch_get_main_queue(),
                ^{
                    (void)kuku_ios_configure_webview_full_bleed_on_main();
                    kuku_ios_eval_js_on_main(@"window.dispatchEvent(new Event('resize'));");
                }
            );
        };
        if (kuku_ios_configure_webview_full_bleed_on_main()) {
            scheduleSettledFullBleed();
        } else {
            dispatch_after(
                dispatch_time(DISPATCH_TIME_NOW, 150 * (int64_t)NSEC_PER_MSEC),
                dispatch_get_main_queue(),
                ^{
                    if (kuku_ios_configure_webview_full_bleed_on_main()) {
                        scheduleSettledFullBleed();
                    } else {
                        dispatch_after(
                            dispatch_time(DISPATCH_TIME_NOW, 600 * (int64_t)NSEC_PER_MSEC),
                            dispatch_get_main_queue(),
                            ^{
                                if (kuku_ios_configure_webview_full_bleed_on_main()) {
                                    scheduleSettledFullBleed();
                                } else {
                                    dispatch_after(
                                        dispatch_time(DISPATCH_TIME_NOW, 1500 * (int64_t)NSEC_PER_MSEC),
                                        dispatch_get_main_queue(),
                                        ^{
                                            if (kuku_ios_configure_webview_full_bleed_on_main()) {
                                                scheduleSettledFullBleed();
                                            }
                                        }
                                    );
                                }
                            }
                        );
                    }
                }
            );
        }
    });
}

void kuku_ios_set_keep_screen_awake(int enabled) {
    int normalized = (enabled != 0) ? 1 : 0;
    __atomic_store_n(&gDesiredKeepScreenAwake, normalized, __ATOMIC_RELEASE);
    kuku_run_on_main_async(^{
        kuku_ios_register_lifecycle_observers_on_main();
        int latest = __atomic_load_n(&gDesiredKeepScreenAwake, __ATOMIC_ACQUIRE);
        [UIApplication sharedApplication].idleTimerDisabled = (latest != 0) ? YES : NO;
    });
}

void kuku_ios_haptic_tap(int style) {
    kuku_run_on_main_async(^{
        kuku_ios_register_lifecycle_observers_on_main();
        kuku_ios_ensure_haptic_generators_on_main();
        UIImpactFeedbackGenerator *gen = sHapticLight;
        if (style == 1) {
            gen = sHapticMedium;
        } else if (style >= 2) {
            gen = sHapticRigid;
        }
        [gen impactOccurred];
        /* Immediately re-arm Taptic Engine for 0-latency subsequent 120Hz taps/key repeats. */
        [gen prepare];
    });
}

// MARK: - Zero-Leak CoreImage QR Decoder

char *kuku_ios_decode_qr_rgba(const uint8_t *rgba, uint32_t width, uint32_t height) {
    if (!rgba || width == 0u || height == 0u || width > 4096u || height > 4096u) {
        return NULL;
    }
    @autoreleasepool {
        size_t bytesPerRow = (size_t)width * 4u;
        size_t bytesLen = bytesPerRow * (size_t)height;
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
        if (!cs) {
            return NULL;
        }
        CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, rgba, bytesLen, NULL);
        if (!provider) {
            CGColorSpaceRelease(cs);
            return NULL;
        }
        CGImageRef cgImg = CGImageCreate(
            (size_t)width,
            (size_t)height,
            8,
            32,
            bytesPerRow,
            cs,
            (CGBitmapInfo)kCGImageAlphaLast | kCGBitmapByteOrderDefault,
            provider,
            NULL,
            false,
            kCGRenderingIntentDefault
        );
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(cs);
        if (!cgImg) {
            return NULL;
        }

        CIImage *ci = [CIImage imageWithCGImage:cgImg];
        CGImageRelease(cgImg);
        if (!ci) {
            return NULL;
        }

        static os_unfair_lock sQrDetectorLock = OS_UNFAIR_LOCK_INIT;
        static CIDetector *sDetector = nil;
        static BOOL sDetectorInitAttempted = NO;

        char *decodedOut = NULL;
        os_unfair_lock_lock(&sQrDetectorLock);
        if (!sDetectorInitAttempted) {
            sDetectorInitAttempted = YES;
            CIContext *ctx = [CIContext contextWithOptions:@{
                kCIContextCacheIntermediates: @NO
            }];
            sDetector = [CIDetector detectorOfType:CIDetectorTypeQRCode
                                           context:ctx
                                           options:@{CIDetectorAccuracy: CIDetectorAccuracyHigh}];
        }
        if (sDetector) {
            NSArray<CIFeature *> *features = [sDetector featuresInImage:ci];
            for (CIFeature *feat in features) {
                if ([feat isKindOfClass:[CIQRCodeFeature class]]) {
                    NSString *msg = ((CIQRCodeFeature *)feat).messageString;
                    if (msg && msg.length > 0) {
                        const char *utf8 = [msg UTF8String];
                        if (utf8) {
                            decodedOut = strdup(utf8);
                            break;
                        }
                    }
                }
            }
        }
        os_unfair_lock_unlock(&sQrDetectorLock);
        return decodedOut;
    }
    return NULL;
}

// MARK: - FaceID / TouchID Biometrics (Strictly Main-Thread Initiated, Deadlock-Free)

int kuku_ios_biometric_available(void) {
    __block int avail = 0;
    (void)kuku_run_on_main_bounded(1500, ^{
        LAContext *ctx = [[LAContext alloc] init];
        NSError *err = nil;
        avail = [ctx canEvaluatePolicy:LAPolicyDeviceOwnerAuthenticationWithBiometrics error:&err] ? 1 : 0;
        [ctx invalidate];
    });
    return avail;
}

int kuku_ios_authenticate_biometric(const char *reason_utf8) {
    NSString *reason = reason_utf8
        ? [NSString stringWithUTF8String:reason_utf8]
        : @"验证面容 ID 或触控 ID 以解锁 KuKu 远程";
    if (!reason || reason.length == 0) {
        reason = @"验证面容 ID 或触控 ID 以解锁 KuKu 远程";
    }

    __block int ok = 0;
    __block int done = 0;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);

    dispatch_block_t evaluateOnMain = ^{
        @autoreleasepool {
            LAContext *ctx = [[LAContext alloc] init];
            NSError *err = nil;
            if (![ctx canEvaluatePolicy:LAPolicyDeviceOwnerAuthenticationWithBiometrics error:&err]) {
                [ctx invalidate];
                __atomic_store_n(&done, 1, __ATOMIC_RELEASE);
                dispatch_semaphore_signal(sem);
                return;
            }
            [ctx evaluatePolicy:LAPolicyDeviceOwnerAuthenticationWithBiometrics
                localizedReason:reason
                          reply:^(BOOL success, NSError * _Nullable error) {
                (void)error;
                ok = success ? 1 : 0;
                [ctx invalidate];
                __atomic_store_n(&done, 1, __ATOMIC_RELEASE);
                dispatch_semaphore_signal(sem);
            }];
        }
    };

    if ([NSThread isMainThread]) {
        // Callers (`authenticate_mobile_biometric`) invoke via `tokio::task::spawn_blocking`;
        // never spin a nested `CFRunLoopRunInMode` on `tao`'s main thread.
        dispatch_async(dispatch_get_main_queue(), evaluateOnMain);
        return 0;
    }

    dispatch_async(dispatch_get_main_queue(), evaluateOnMain);
    dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 45000 * (int64_t)NSEC_PER_MSEC));
    return ok;
}

int kuku_ios_ensure_camera_permission(void) {
    AVAuthorizationStatus st = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
    if (st == AVAuthorizationStatusAuthorized) {
        return 1;
    }
    if (st == AVAuthorizationStatusNotDetermined) {
        __block int granted = 0;
        __block int done = 0;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        dispatch_block_t reqBlock = ^{
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL ok) {
                granted = ok ? 1 : 0;
                __atomic_store_n(&done, 1, __ATOMIC_RELEASE);
                dispatch_semaphore_signal(sem);
            }];
        };
        if ([NSThread isMainThread]) {
            // Callers (`ensure_mobile_camera_permission`) invoke via `tokio::task::spawn_blocking`;
            // never spin a nested `CFRunLoopRunInMode` on `tao`'s main thread.
            dispatch_async(dispatch_get_main_queue(), reqBlock);
            return 0;
        }
        dispatch_async(dispatch_get_main_queue(), reqBlock);
        dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 15000 * (int64_t)NSEC_PER_MSEC));
        return granted;
    }
    return 0;
}

// MARK: - Native Background Picture-in-Picture (`AVSampleBufferDisplayLayer` + `AVPictureInPictureController`)

typedef void (*kuku_ios_pip_cb_t)(int active);

static kuku_ios_pip_cb_t gPipStateCb = NULL;
static uint32_t gPipIsActive = 0;

static void kuku_ios_notify_pip_active(BOOL active) {
    uint32_t nextVal = active ? 1u : 0u;
    uint32_t prev = __atomic_exchange_n(&gPipIsActive, nextVal, __ATOMIC_ACQ_REL);
    kuku_ios_pip_cb_t cb = gPipStateCb;
    if (cb && prev != nextVal) {
        cb(active ? 1 : 0);
    }
}

@interface KukuIosPipHostView : UIView
@end

@implementation KukuIosPipHostView
+ (Class)layerClass {
    return [AVSampleBufferDisplayLayer class];
}
- (AVSampleBufferDisplayLayer *)sampleLayer {
    return (AVSampleBufferDisplayLayer *)self.layer;
}
@end

@interface KukuIosPipManager : NSObject <AVPictureInPictureControllerDelegate>
@property (nonatomic, strong) KukuIosPipHostView *hostView;
@property (nonatomic, strong) AVPictureInPictureController *pipController;
@property (nonatomic, assign) BOOL eligible;
@property (nonatomic, assign) uint32_t targetW;
@property (nonatomic, assign) uint32_t targetH;
@end

@implementation KukuIosPipManager {
    os_unfair_lock _codecLock;
    CMVideoFormatDescriptionRef _videoDesc;
    BOOL _descIsHevc;
    uint8_t *_vps;
    size_t _vpsLen;
    uint8_t *_sps;
    size_t _spsLen;
    uint8_t *_pps;
    size_t _ppsLen;
    uint64_t _ptsCounter;
    BOOL _hasEnqueuedAnyFrame;
}

+ (instancetype)shared {
    static KukuIosPipManager *inst = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        inst = [[KukuIosPipManager alloc] init];
    });
    return inst;
}

- (instancetype)init {
    self = [super init];
    if (self) {
        _codecLock = OS_UNFAIR_LOCK_INIT;
        _targetW = 16u;
        _targetH = 9u;
    }
    return self;
}

- (void)dealloc {
    os_unfair_lock_lock(&_codecLock);
    if (_videoDesc) {
        CFRelease(_videoDesc);
        _videoDesc = NULL;
    }
    if (_vps) { free(_vps); _vps = NULL; }
    if (_sps) { free(_sps); _sps = NULL; }
    if (_pps) { free(_pps); _pps = NULL; }
    os_unfair_lock_unlock(&_codecLock);
}

- (void)attachHostViewOnMainIfNeeded {
    UIWindow *win = kuku_ios_find_key_window_on_main();
    UIView *parent = win.rootViewController.view ?: win;
    if (!parent) {
        return;
    }
    if (!self.hostView) {
        KukuIosPipHostView *hv = [[KukuIosPipHostView alloc] initWithFrame:CGRectMake(0, 0, 2, 2)];
        hv.alpha = 0.01f;
        hv.userInteractionEnabled = NO;
        hv.clipsToBounds = YES;
        hv.sampleLayer.videoGravity = AVLayerVideoGravityResizeAspect;
        self.hostView = hv;
    }
    if (self.hostView.superview != parent) {
        [self.hostView removeFromSuperview];
        [parent insertSubview:self.hostView atIndex:0];
    }
}

- (void)ensurePipControllerOnMain {
    if (![AVPictureInPictureController isPictureInPictureSupported]) {
        return;
    }
    [self attachHostViewOnMainIfNeeded];
    if (!self.hostView) {
        return;
    }
    if (!self.pipController) {
        if (@available(iOS 15.0, *)) {
            Class csCls = NSClassFromString(@"AVPictureInPictureControllerContentSource");
            if (csCls) {
                SEL initSel = NSSelectorFromString(@"initWithSampleBufferDisplayLayer:playbackDelegate:");
                id csAlloc = [csCls alloc];
                if (csAlloc && [csAlloc respondsToSelector:initSel]) {
                    id contentSource = ((id (*)(id, SEL, id, id))objc_msgSend)(
                        csAlloc,
                        initSel,
                        self.hostView.sampleLayer,
                        self
                    );
                    if (contentSource) {
                        SEL pipInitSel = NSSelectorFromString(@"initWithContentSource:");
                        id pipAlloc = [AVPictureInPictureController alloc];
                        if (pipAlloc && [pipAlloc respondsToSelector:pipInitSel]) {
                            self.pipController = ((id (*)(id, SEL, id))objc_msgSend)(
                                pipAlloc,
                                pipInitSel,
                                contentSource
                            );
                        }
                    }
                }
            }
        }
        if (self.pipController) {
            self.pipController.delegate = self;
            if (@available(iOS 14.0, *)) {
                self.pipController.requiresLinearPlayback = YES;
            }
        }
    }
    if (self.pipController) {
        if (@available(iOS 14.2, *)) {
            self.pipController.canStartPictureInPictureAutomaticallyFromInline = self.eligible ? YES : NO;
        }
    }
}

- (void)enqueueSampleBufferOnLayer:(CMSampleBufferRef)sb {
    if (!sb) return;
    AVSampleBufferDisplayLayer *layer = self.hostView.sampleLayer;
    if (!layer) return;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    if (layer.status == AVQueuedSampleBufferRenderingStatusFailed) {
        [layer flush];
    }
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sb, YES);
    if (attachments && CFArrayGetCount(attachments) > 0) {
        CFMutableDictionaryRef dict =
            (CFMutableDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
        if (dict) {
            CFDictionarySetValue(dict, kCMSampleAttachmentKey_DisplayImmediately, kCFBooleanTrue);
        }
    }
    [layer enqueueSampleBuffer:sb];
#pragma clang diagnostic pop
    _hasEnqueuedAnyFrame = YES;
}

- (void)enqueuePrimingBlackFrameOnMainWithWidth:(uint32_t)w height:(uint32_t)h {
    uint32_t pw = (w >= 16u && h >= 9u) ? 64u : 32u;
    uint32_t ph = (w >= 16u && h >= 9u)
        ? (uint32_t)(((double)pw * (double)h / (double)w) + 0.5)
        : 32u;
    pw = (pw & ~1u);
    ph = (ph & ~1u);
    if (pw < 16u) pw = 16u;
    if (ph < 16u) ph = 16u;
    if (ph > 256u) ph = 256u;

    CVPixelBufferRef pb = NULL;
    NSDictionary *attrs = @{
        (id)kCVPixelBufferCGImageCompatibilityKey: @YES,
        (id)kCVPixelBufferCGBitmapContextCompatibilityKey: @YES,
    };
    CVReturn cr = CVPixelBufferCreate(
        kCFAllocatorDefault,
        (size_t)pw,
        (size_t)ph,
        kCVPixelFormatType_32BGRA,
        (__bridge CFDictionaryRef)attrs,
        &pb
    );
    if (cr != kCVReturnSuccess || !pb) return;
    if (CVPixelBufferLockBaseAddress(pb, 0) == kCVReturnSuccess) {
        size_t bpr = CVPixelBufferGetBytesPerRow(pb);
        uint8_t *base = (uint8_t *)CVPixelBufferGetBaseAddress(pb);
        if (base) {
            for (size_t y = 0; y < (size_t)ph; y++) {
                uint32_t *row = (uint32_t *)(base + y * bpr);
                for (size_t x = 0; x < (size_t)pw; x++) {
                    row[x] = 0xFF000000u;
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pb, 0);
    }
    CMVideoFormatDescriptionRef desc = NULL;
    if (CMVideoFormatDescriptionCreateForImageBuffer(kCFAllocatorDefault, pb, &desc) == noErr && desc) {
        CMSampleTimingInfo timing = kCMTimingInfoInvalid;
        uint64_t pts = __atomic_add_fetch(&_ptsCounter, 1ULL, __ATOMIC_RELAXED);
        timing.presentationTimeStamp = CMTimeMake((int64_t)pts * 1500LL, 90000);
        timing.duration = CMTimeMake(3000, 90000);
        CMSampleBufferRef sb = NULL;
        if (CMSampleBufferCreateReadyWithImageBuffer(
                kCFAllocatorDefault, pb, desc, &timing, &sb) == noErr && sb) {
            [self enqueueSampleBufferOnLayer:sb];
            CFRelease(sb);
        }
        CFRelease(desc);
    }
    CVPixelBufferRelease(pb);
}

// `AVPictureInPictureSampleBufferPlaybackDelegate` selector implementations (iOS 15.0+)
- (void)pictureInPictureController:(__unused AVPictureInPictureController *)pictureInPictureController
                        setPlaying:(__unused BOOL)playing {
}

- (CMTimeRange)pictureInPictureControllerTimeRangeForPlayback:
    (__unused AVPictureInPictureController *)pictureInPictureController {
    return CMTimeRangeMake(kCMTimeZero, CMTimeMake(86400, 1));
}

- (BOOL)pictureInPictureControllerIsPlaybackPaused:
    (__unused AVPictureInPictureController *)pictureInPictureController {
    return NO;
}

- (void)pictureInPictureController:(__unused AVPictureInPictureController *)pictureInPictureController
         didTransitionToRenderSize:(__unused CMVideoDimensions)newRenderSize {
}

- (void)pictureInPictureController:(__unused AVPictureInPictureController *)pictureInPictureController
                    skipByInterval:(__unused CMTime)skipInterval
                 completionHandler:(void (^)(void))completionHandler {
    if (completionHandler) completionHandler();
}

// `AVPictureInPictureControllerDelegate`
- (void)pictureInPictureControllerWillStartPictureInPicture:
    (__unused AVPictureInPictureController *)pictureInPictureController {
    kuku_ios_notify_pip_active(YES);
}

- (void)pictureInPictureControllerDidStartPictureInPicture:
    (__unused AVPictureInPictureController *)pictureInPictureController {
    kuku_ios_notify_pip_active(YES);
}

- (void)pictureInPictureController:(__unused AVPictureInPictureController *)pictureInPictureController
failedToStartPictureInPictureWithError:(__unused NSError *)error {
    kuku_ios_notify_pip_active(NO);
}

- (void)pictureInPictureControllerDidStopPictureInPicture:
    (__unused AVPictureInPictureController *)pictureInPictureController {
    kuku_ios_notify_pip_active(NO);
}

- (void)pictureInPictureController:(__unused AVPictureInPictureController *)pictureInPictureController
restoreUserInterfaceForPictureInPictureStopWithCompletionHandler:
    (void (^)(BOOL restored))completionHandler {
    kuku_ios_notify_pip_active(NO);
    if (completionHandler) {
        completionHandler(YES);
    }
}

static BOOL kuku_pip_bytes_equal(const uint8_t *a, size_t alen, const uint8_t *b, size_t blen) {
    if (!a || !b || alen != blen) return NO;
    return memcmp(a, b, alen) == 0 ? YES : NO;
}

static void kuku_pip_replace_buf(uint8_t **dst, size_t *dst_len, const uint8_t *src, size_t len) {
    if (*dst) {
        free(*dst);
        *dst = NULL;
    }
    *dst_len = 0;
    if (src && len > 0) {
        uint8_t *copy = (uint8_t *)malloc(len);
        if (copy) {
            memcpy(copy, src, len);
            *dst = copy;
            *dst_len = len;
        }
    }
}

- (void)pushAnnexB:(const uint8_t *)annexB length:(size_t)len isHevc:(BOOL)isHevc {
    if (!annexB || len < 4u) return;

    const uint8_t *nalPtrs[64];
    size_t nalLens[64];
    size_t nalCount = 0;
    size_t i = 0;
    size_t curStart = SIZE_MAX;

    while (i + 2u < len) {
        size_t scLen = 0;
        if (annexB[i] == 0u && annexB[i + 1u] == 0u) {
            if (annexB[i + 2u] == 1u) {
                scLen = 3u;
            } else if (i + 3u < len && annexB[i + 2u] == 0u && annexB[i + 3u] == 1u) {
                scLen = 4u;
            }
        }
        if (scLen > 0) {
            if (curStart != SIZE_MAX && nalCount < 64u) {
                size_t end = i;
                while (end > curStart && annexB[end - 1u] == 0u) end--;
                if (end > curStart) {
                    nalPtrs[nalCount] = annexB + curStart;
                    nalLens[nalCount] = end - curStart;
                    nalCount++;
                }
            }
            curStart = i + scLen;
            i += scLen;
            continue;
        }
        i++;
    }
    if (curStart != SIZE_MAX && nalCount < 64u) {
        size_t end = len;
        while (end > curStart && annexB[end - 1u] == 0u) end--;
        if (end > curStart) {
            nalPtrs[nalCount] = annexB + curStart;
            nalLens[nalCount] = end - curStart;
            nalCount++;
        }
    }
    if (nalCount == 0) return;

    const uint8_t *vpsPtr = NULL; size_t vpsLen = 0;
    const uint8_t *spsPtr = NULL; size_t spsLen = 0;
    const uint8_t *ppsPtr = NULL; size_t ppsLen = 0;
    size_t vclTotalBytes = 0;
    size_t vclIndices[64];
    size_t vclCount = 0;

    for (size_t k = 0; k < nalCount; k++) {
        const uint8_t *np = nalPtrs[k];
        size_t nl = nalLens[k];
        if (nl == 0) continue;
        if (isHevc) {
            uint8_t ntype = (np[0] >> 1) & 0x3Fu;
            if (ntype == 32u) { vpsPtr = np; vpsLen = nl; continue; }
            if (ntype == 33u) { spsPtr = np; spsLen = nl; continue; }
            if (ntype == 34u) { ppsPtr = np; ppsLen = nl; continue; }
            if (ntype <= 31u || ntype == 39u || ntype == 40u) {
                vclIndices[vclCount++] = k;
                vclTotalBytes += 4u + nl;
            }
        } else {
            uint8_t ntype = np[0] & 0x1Fu;
            if (ntype == 7u) { spsPtr = np; spsLen = nl; continue; }
            if (ntype == 8u) { ppsPtr = np; ppsLen = nl; continue; }
            if (ntype >= 1u && ntype <= 6u) {
                vclIndices[vclCount++] = k;
                vclTotalBytes += 4u + nl;
            }
        }
    }
    if (vclCount == 0 || vclTotalBytes == 0) return;

    os_unfair_lock_lock(&_codecLock);
    BOOL paramsChanged = (_descIsHevc != isHevc) || (_videoDesc == NULL);
    if (isHevc && vpsPtr) {
        if (!kuku_pip_bytes_equal(_vps, _vpsLen, vpsPtr, vpsLen)) {
            kuku_pip_replace_buf(&_vps, &_vpsLen, vpsPtr, vpsLen);
            paramsChanged = YES;
        }
    }
    if (spsPtr && !kuku_pip_bytes_equal(_sps, _spsLen, spsPtr, spsLen)) {
        kuku_pip_replace_buf(&_sps, &_spsLen, spsPtr, spsLen);
        paramsChanged = YES;
    }
    if (ppsPtr && !kuku_pip_bytes_equal(_pps, _ppsLen, ppsPtr, ppsLen)) {
        kuku_pip_replace_buf(&_pps, &_ppsLen, ppsPtr, ppsLen);
        paramsChanged = YES;
    }
    if (paramsChanged) {
        CMVideoFormatDescriptionRef nextDesc = NULL;
        if (isHevc) {
            if (_vps && _sps && _pps) {
                const uint8_t *ptrs[3] = { _vps, _sps, _pps };
                size_t lens[3] = { _vpsLen, _spsLen, _ppsLen };
                if (@available(iOS 11.0, *)) {
                    (void)CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                        kCFAllocatorDefault, 3, ptrs, lens, 4, NULL, &nextDesc);
                }
            }
        } else if (_sps && _pps) {
            const uint8_t *ptrs[2] = { _sps, _pps };
            size_t lens[2] = { _spsLen, _ppsLen };
            (void)CMVideoFormatDescriptionCreateFromH264ParameterSets(
                kCFAllocatorDefault, 2, ptrs, lens, 4, &nextDesc);
        }
        if (nextDesc) {
            if (_videoDesc) CFRelease(_videoDesc);
            _videoDesc = nextDesc;
            _descIsHevc = isHevc;
        }
    }
    CMVideoFormatDescriptionRef desc = _videoDesc ? (CMVideoFormatDescriptionRef)CFRetain(_videoDesc) : NULL;
    os_unfair_lock_unlock(&_codecLock);
    if (!desc) return;

    uint8_t *avccMem = (uint8_t *)malloc(vclTotalBytes);
    if (!avccMem) {
        CFRelease(desc);
        return;
    }
    size_t writeOff = 0;
    for (size_t idx = 0; idx < vclCount; idx++) {
        size_t k = vclIndices[idx];
        const uint8_t *np = nalPtrs[k];
        size_t nl = nalLens[k];
        uint32_t beLen = CFSwapInt32HostToBig((uint32_t)nl);
        memcpy(avccMem + writeOff, &beLen, 4u);
        memcpy(avccMem + writeOff + 4u, np, nl);
        writeOff += 4u + nl;
    }

    CMBlockBufferRef blockBuf = NULL;
    OSStatus bs = CMBlockBufferCreateWithMemoryBlock(
        kCFAllocatorDefault,
        avccMem,
        vclTotalBytes,
        kCFAllocatorMalloc,
        NULL,
        0,
        vclTotalBytes,
        0,
        &blockBuf
    );
    if (bs != kCMBlockBufferNoErr || !blockBuf) {
        free(avccMem);
        CFRelease(desc);
        return;
    }

    uint64_t pts = __atomic_add_fetch(&_ptsCounter, 1ULL, __ATOMIC_RELAXED);
    CMSampleTimingInfo timing = kCMTimingInfoInvalid;
    timing.presentationTimeStamp = CMTimeMake((int64_t)pts * 1500LL, 90000);
    timing.duration = CMTimeMake(1500, 90000);
    size_t sampleSize = vclTotalBytes;
    CMSampleBufferRef sb = NULL;
    OSStatus ss = CMSampleBufferCreateReady(
        kCFAllocatorDefault,
        blockBuf,
        desc,
        1,
        1,
        &timing,
        1,
        &sampleSize,
        &sb
    );
    CFRelease(blockBuf);
    CFRelease(desc);
    if (ss == noErr && sb) {
        kuku_run_on_main_async(^{
            [self enqueueSampleBufferOnLayer:sb];
            CFRelease(sb);
        });
    } else if (sb) {
        CFRelease(sb);
    }
}

- (void)pushRgba:(const uint8_t *)rgba width:(uint32_t)w height:(uint32_t)h {
    if (!rgba || w < 2u || h < 2u) return;
    CVPixelBufferRef pb = NULL;
    NSDictionary *attrs = @{
        (id)kCVPixelBufferCGImageCompatibilityKey: @YES,
        (id)kCVPixelBufferCGBitmapContextCompatibilityKey: @YES,
    };
    if (CVPixelBufferCreate(
            kCFAllocatorDefault, (size_t)w, (size_t)h,
            kCVPixelFormatType_32BGRA, (__bridge CFDictionaryRef)attrs, &pb) != kCVReturnSuccess || !pb) {
        return;
    }
    if (CVPixelBufferLockBaseAddress(pb, 0) == kCVReturnSuccess) {
        size_t dstStride = CVPixelBufferGetBytesPerRow(pb);
        uint8_t *dstBase = (uint8_t *)CVPixelBufferGetBaseAddress(pb);
        if (dstBase) {
            for (uint32_t y = 0; y < h; y++) {
                const uint32_t *srcRow = (const uint32_t *)(rgba + (size_t)y * (size_t)w * 4u);
                uint32_t *dstRow = (uint32_t *)(dstBase + (size_t)y * dstStride);
                for (uint32_t x = 0; x < w; x++) {
                    uint32_t px = srcRow[x];
                    // RGBA little-endian bytes [R,G,B,A] -> BGRA bytes [B,G,R,A]
                    uint32_t r = px & 0x000000FFu;
                    uint32_t g = px & 0x0000FF00u;
                    uint32_t b = (px >> 16) & 0x000000FFu;
                    dstRow[x] = b | g | (r << 16) | 0xFF000000u;
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pb, 0);
    }
    CMVideoFormatDescriptionRef desc = NULL;
    if (CMVideoFormatDescriptionCreateForImageBuffer(kCFAllocatorDefault, pb, &desc) == noErr && desc) {
        uint64_t pts = __atomic_add_fetch(&_ptsCounter, 1ULL, __ATOMIC_RELAXED);
        CMSampleTimingInfo timing = kCMTimingInfoInvalid;
        timing.presentationTimeStamp = CMTimeMake((int64_t)pts * 1500LL, 90000);
        timing.duration = CMTimeMake(3000, 90000);
        CMSampleBufferRef sb = NULL;
        if (CMSampleBufferCreateReadyWithImageBuffer(
                kCFAllocatorDefault, pb, desc, &timing, &sb) == noErr && sb) {
            kuku_run_on_main_async(^{
                [self enqueueSampleBufferOnLayer:sb];
                CFRelease(sb);
            });
        }
        CFRelease(desc);
    }
    CVPixelBufferRelease(pb);
}

@end

void kuku_ios_pip_register_callback(kuku_ios_pip_cb_t cb) {
    gPipStateCb = cb;
}

int kuku_ios_pip_is_active(void) {
    return __atomic_load_n(&gPipIsActive, __ATOMIC_ACQUIRE) != 0u ? 1 : 0;
}

int kuku_ios_pip_set_auto_state(int eligible, uint32_t width, uint32_t height) {
    if (@available(iOS 15.0, *)) {
        int want = eligible != 0 ? 1 : 0;
        __atomic_store_n(&gPipDesiredEligible, want, __ATOMIC_RELEASE);
        kuku_run_on_main_async(^{
            kuku_ios_register_lifecycle_observers_on_main();
            kuku_ios_apply_audio_session_for_pip_locked(want != 0);
            KukuIosPipManager *mgr = [KukuIosPipManager shared];
            mgr.eligible = want != 0;
            mgr.targetW = width >= 16u ? width : 16u;
            mgr.targetH = height >= 9u ? height : 9u;
            [mgr ensurePipControllerOnMain];
            if (want != 0) {
                [mgr enqueuePrimingBlackFrameOnMainWithWidth:mgr.targetW height:mgr.targetH];
            } else if (mgr.pipController && mgr.pipController.isPictureInPictureActive) {
                [mgr.pipController stopPictureInPicture];
            }
        });
        return want;
    }
    __atomic_store_n(&gPipDesiredEligible, 0, __ATOMIC_RELEASE);
    return 0;
}

int kuku_ios_pip_enter_now(uint32_t width, uint32_t height) {
    if (![AVPictureInPictureController isPictureInPictureSupported]) {
        return 0;
    }
    int resultFlags = 0;
    if (@available(iOS 15.0, *)) {
        resultFlags = 1 | 2; // supported | start requested
        uint32_t clampedW = width >= 16u ? width : 16u;
        uint32_t clampedH = height >= 9u ? height : 9u;
        __atomic_store_n(&gPipDesiredEligible, 1, __ATOMIC_RELEASE);
        kuku_run_on_main_async(^{
            kuku_ios_register_lifecycle_observers_on_main();
            kuku_ios_apply_audio_session_for_pip_locked(YES);
            KukuIosPipManager *mgr = [KukuIosPipManager shared];
            mgr.eligible = YES;
            mgr.targetW = clampedW;
            mgr.targetH = clampedH;
            [mgr ensurePipControllerOnMain];
            if (mgr.pipController) {
                [mgr enqueuePrimingBlackFrameOnMainWithWidth:mgr.targetW height:mgr.targetH];
                if (!mgr.pipController.isPictureInPictureActive) {
                    [mgr.pipController startPictureInPicture];
                }
            }
        });
    }
    return resultFlags;
}

void kuku_ios_pip_push_packet(const uint8_t *pkt, size_t len) {
    if (!pkt || len < 12u) return;
    uint32_t w0 = 0;
    memcpy(&w0, pkt, 4u);
    KukuIosPipManager *mgr = [KukuIosPipManager shared];
    if (w0 == KUKU_LIVE_H264_PACKET_MAGIC) {
        if (len <= 20u) return;
        uint32_t flags = 0;
        memcpy(&flags, pkt + 16u, 4u);
        // iOS `AVSampleBufferDisplayLayer` PiP only consumes single-stream H.264/HEVC Annex-B;
        // ignore Dual YUV444 (bit 2 = 4), AV1 OBU (bit 3 = 8), and VP9 (bit 4 = 16) frames.
        if ((flags & (4u | 8u | 16u)) != 0u) return;
        BOOL isHevc = (flags & 2u) != 0u;
        [mgr pushAnnexB:pkt + 20u length:len - 20u isHevc:isHevc];
        return;
    }
    uint32_t h = 0;
    memcpy(&h, pkt + 4u, 4u);
    size_t rgbaNeeded = (size_t)w0 * (size_t)h * 4u;
    if (w0 >= 2u && h >= 2u && len >= 12u + rgbaNeeded) {
        [mgr pushRgba:pkt + 12u width:w0 height:h];
    }
}

// MARK: - WKWebView Redundant 44pt Form `inputAccessoryView` (`▲ ▼ ✓`) Suppression

static Class kuku_ios_find_wk_content_class(UIView *view) {
    if (!view) {
        return Nil;
    }
    Class uiViewCls = [UIView class];
    Class uiRespCls = [UIResponder class];
    Class cls = [view class];
    while (cls && cls != uiViewCls && cls != uiRespCls) {
        const char *rawName = class_getName(cls);
        if (rawName && strncmp(rawName, "WKContent", 9) == 0) {
            return cls;
        }
        cls = class_getSuperclass(cls);
    }
    return Nil;
}

static BOOL kuku_ios_suppress_wk_accessory_in_view_on_main(
    UIView *root,
    Class wkWebViewCls,
    BOOL insideWebView,
    CFMutableSetRef swizzledClasses
) {
    if (!root || !swizzledClasses) {
        return NO;
    }
    BOOL inWeb = insideWebView || (wkWebViewCls != Nil && [root isKindOfClass:wkWebViewCls]);
    BOOL foundAny = NO;
    if (inWeb) {
        Class contentCls = kuku_ios_find_wk_content_class(root);
        if (contentCls != Nil) {
            foundAny = YES;
            if (!CFSetContainsValue(swizzledClasses, (const void *)contentCls)) {
                /*
                 * KVO-safe & App-Store-compliant `inputAccessoryView` suppression:
                 * Swizzle `@selector(inputAccessoryView)` directly on `[contentView class]` (never calling
                 * `object_setClass` on the instance, which preserves any `NSKVONotifying_` runtime wrapper)
                 * so iOS omits Apple's 44pt `▲ ▼ ✓` form toolbar above the soft keyboard while keeping
                 * `KuKu Remote`'s own `MobileKeyboardDock` and native IME candidate bar intact.
                 */
                SEL sel = @selector(inputAccessoryView);
                IMP nilAccessoryImp = imp_implementationWithBlock(^UIView *(__unused id selfObj) {
                    return nil;
                });
                Method origMethod = class_getInstanceMethod(contentCls, sel);
                const char *types = origMethod ? method_getTypeEncoding(origMethod) : "@@:";
                if (!class_addMethod(contentCls, sel, nilAccessoryImp, types) && origMethod) {
                    (void)method_setImplementation(origMethod, nilAccessoryImp);
                }
                CFSetAddValue(swizzledClasses, (const void *)contentCls);
                if ([root isFirstResponder]) {
                    [root reloadInputViews];
                    __weak UIView *weakRoot = root;
                    dispatch_async(dispatch_get_main_queue(), ^{
                        UIView *strongRoot = weakRoot;
                        if (strongRoot && [strongRoot isFirstResponder]) {
                            [strongRoot reloadInputViews];
                        }
                    });
                }
            }
        }
    }
    for (UIView *sub in root.subviews) {
        if (kuku_ios_suppress_wk_accessory_in_view_on_main(sub, wkWebViewCls, inWeb, swizzledClasses)) {
            foundAny = YES;
        }
    }
    return foundAny;
}

static BOOL kuku_ios_suppress_wk_input_accessory_on_main(void) {
    if (![NSThread isMainThread]) {
        kuku_run_on_main_async(^{
            (void)kuku_ios_suppress_wk_input_accessory_on_main();
        });
        return NO;
    }
    static CFMutableSetRef sSwizzledClasses = NULL;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        sSwizzledClasses = CFSetCreateMutable(kCFAllocatorDefault, 0, NULL);
    });
    if (!sSwizzledClasses) {
        return NO;
    }
    Class wkWebViewCls = NSClassFromString(@"WKWebView");
    BOOL foundAny = NO;
    UIApplication *app = [UIApplication sharedApplication];
    for (UIScene *scene in app.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        UIWindowScene *ws = (UIWindowScene *)scene;
        for (UIWindow *win in ws.windows) {
            if (kuku_ios_suppress_wk_accessory_in_view_on_main(win, wkWebViewCls, NO, sSwizzledClasses)) {
                foundAny = YES;
            }
        }
    }
    if (!foundAny) {
        UIWindow *fallbackWin = kuku_ios_find_key_window_on_main();
        if (fallbackWin &&
            kuku_ios_suppress_wk_accessory_in_view_on_main(fallbackWin, wkWebViewCls, NO, sSwizzledClasses)) {
            foundAny = YES;
        }
    }
    return foundAny;
}

// MARK: - Native Screen Orientation & Immersive System Bars (iOS 14.0+)

// 0 = AUTO (0° / +90° / -90° following OS Auto-Rotate)
// 1 = LOCKED_PORTRAIT
// 2 = LOCKED_LANDSCAPE (+90° & -90° sensor landscape)
// 3 = TEMP_LANDSCAPE (`auto_landscape` / `manual_landscape` -> auto-unlocks to 0 on physical rotation)
// 4 = TEMP_PORTRAIT (`manual_portrait` -> auto-unlocks to 0 once upright or physically rotated)
static NSInteger s_kuku_orientation_mode = 0;
static UIDeviceOrientation s_kuku_temp_initial_phys_orient = UIDeviceOrientationUnknown;
static NSUInteger s_kuku_orient_generation = 0;
static NSUInteger s_kuku_viewport_sync_generation = 0;
static BOOL s_kuku_device_orient_active = NO;
static UIInterfaceOrientation s_kuku_last_scene_orient = UIInterfaceOrientationUnknown;
static BOOL s_kuku_immersive_bars = NO;
static BOOL s_kuku_hw_key_capture_enabled = NO;
static BOOL s_kuku_trackpad_capture_enabled = NO;
static __weak UIViewController *s_kuku_root_vc = nil;

static void kuku_ios_set_device_orientation_monitoring_on_main(BOOL active) {
    UIDevice *dev = [UIDevice currentDevice];
    if (active && !s_kuku_device_orient_active) {
        [dev beginGeneratingDeviceOrientationNotifications];
        s_kuku_device_orient_active = YES;
    } else if (!active && s_kuku_device_orient_active) {
        [dev endGeneratingDeviceOrientationNotifications];
        s_kuku_device_orient_active = NO;
    }
}

static UIInterfaceOrientationMask kuku_ios_full_auto_mask(void) {
    return ([UIDevice currentDevice].userInterfaceIdiom == UIUserInterfaceIdiomPad)
        ? UIInterfaceOrientationMaskAll
        : UIInterfaceOrientationMaskAllButUpsideDown;
}

static UIInterfaceOrientationMask kuku_ios_portrait_mask_for_idiom(void) {
    return ([UIDevice currentDevice].userInterfaceIdiom == UIUserInterfaceIdiomPad)
        ? (UIInterfaceOrientationMaskPortrait | UIInterfaceOrientationMaskPortraitUpsideDown)
        : UIInterfaceOrientationMaskPortrait;
}

static BOOL kuku_ios_is_ipad_multitasking_on_main(UIWindow *win) {
    if ([UIDevice currentDevice].userInterfaceIdiom != UIUserInterfaceIdiomPad) {
        return NO;
    }
    if (!win) {
        win = kuku_ios_find_key_window_on_main();
    }
    if (!win) {
        return NO;
    }
    UIWindowScene *ws = win.windowScene;
    if (@available(iOS 16.0, *)) {
        if (ws && !ws.isFullScreen) {
            return YES;
        }
    }
    if (ws && ws.screen) {
        CGRect winBounds = win.bounds;
        CGRect screenBounds = ws.screen.bounds;
        if (fabs(winBounds.size.width - screenBounds.size.width) > 1.0 ||
            fabs(winBounds.size.height - screenBounds.size.height) > 1.0) {
            return YES;
        }
    }
    return NO;
}

typedef UIInterfaceOrientationMask (*kuku_vc_orient_imp_t)(id, SEL);
typedef BOOL (*kuku_vc_bool_imp_t)(id, SEL);
typedef UIRectEdge (*kuku_vc_rect_edge_imp_t)(id, SEL);
typedef void (*kuku_vc_presses_imp_t)(id, SEL, NSSet<UIPress *> *, UIPressesEvent *);
typedef void (*kuku_wk_eval_js_imp_t)(id, SEL, NSString *, void (^)(id, NSError *));

static IMP s_orig_supported_orientations = NULL;
static IMP s_orig_should_autorotate = NULL;
static IMP s_orig_prefers_status_bar_hidden = NULL;
static IMP s_orig_prefers_home_indicator_auto_hidden = NULL;
static IMP s_orig_preferred_screen_edges = NULL;
static IMP s_orig_presses_began = NULL;
static IMP s_orig_presses_ended = NULL;
static IMP s_orig_presses_cancelled = NULL;

static UIView *kuku_ios_find_wkwebview_in_view_on_main(UIView *root, Class wkCls) {
    if (!root || !wkCls) return nil;
    if ([root isKindOfClass:wkCls]) return root;
    for (UIView *sub in root.subviews) {
        UIView *found = kuku_ios_find_wkwebview_in_view_on_main(sub, wkCls);
        if (found) return found;
    }
    return nil;
}

static UIView *kuku_ios_find_active_wkwebview_on_main(void) {
    Class wkCls = NSClassFromString(@"WKWebView");
    if (!wkCls) return nil;
    UIWindow *keyWin = kuku_ios_find_key_window_on_main();
    if (keyWin) {
        UIView *found = kuku_ios_find_wkwebview_in_view_on_main(keyWin, wkCls);
        if (found) return found;
    }
    UIApplication *app = [UIApplication sharedApplication];
    for (UIScene *scene in app.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) continue;
        for (UIWindow *win in ((UIWindowScene *)scene).windows) {
            UIView *found = kuku_ios_find_wkwebview_in_view_on_main(win, wkCls);
            if (found) return found;
        }
    }
    return nil;
}

static void kuku_ios_eval_js_on_main(NSString *js) {
    if (!js || js.length == 0) return;
    UIView *wv = kuku_ios_find_active_wkwebview_on_main();
    if (!wv) return;
    SEL sel = NSSelectorFromString(@"evaluateJavaScript:completionHandler:");
    if (![wv respondsToSelector:sel]) return;
    IMP imp = [wv methodForSelector:sel];
    if (!imp) return;
    ((kuku_wk_eval_js_imp_t)(void *)imp)(wv, sel, js, nil);
}

static const char *kuku_ios_hid_usage_to_dom_code(NSInteger usage) {
    static const char * const kAlphaCodes[26] = {
        "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI",
        "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR",
        "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ"
    };
    static const char * const kDigitCodes[9] = {
        "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9"
    };
    static const char * const kFnCodes[12] = {
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"
    };
    static const char * const kExtFnCodes[12] = {
        "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24"
    };
    if (usage >= 0x04 && usage <= 0x1D) return kAlphaCodes[usage - 0x04];
    if (usage >= 0x1E && usage <= 0x26) return kDigitCodes[usage - 0x1E];
    if (usage >= 0x3A && usage <= 0x45) return kFnCodes[usage - 0x3A];
    if (usage >= 0x68 && usage <= 0x73) return kExtFnCodes[usage - 0x68];
    switch (usage) {
        case 0x27: return "Digit0";
        case 0x28: return "Enter";
        case 0x29: return "Escape";
        case 0x2A: return "Backspace";
        case 0x2B: return "Tab";
        case 0x2C: return "Space";
        case 0x2D: return "Minus";
        case 0x2E: return "Equal";
        case 0x2F: return "BracketLeft";
        case 0x30: return "BracketRight";
        case 0x31:
        case 0x32: return "Backslash";
        case 0x33: return "Semicolon";
        case 0x34: return "Quote";
        case 0x35: return "Backquote";
        case 0x36: return "Comma";
        case 0x37: return "Period";
        case 0x38: return "Slash";
        case 0x39: return "CapsLock";
        case 0x46: return "PrintScreen";
        case 0x47: return "ScrollLock";
        case 0x48: return "Pause";
        case 0x49: return "Insert";
        case 0x4A: return "Home";
        case 0x4B: return "PageUp";
        case 0x4C: return "Delete";
        case 0x4D: return "End";
        case 0x4E: return "PageDown";
        case 0x4F: return "ArrowRight";
        case 0x50: return "ArrowLeft";
        case 0x51: return "ArrowDown";
        case 0x52: return "ArrowUp";
        case 0x53: return "NumLock";
        case 0x54: return "NumpadDivide";
        case 0x55: return "NumpadMultiply";
        case 0x56: return "NumpadSubtract";
        case 0x57: return "NumpadAdd";
        case 0x58: return "NumpadEnter";
        case 0x59: return "Numpad1";
        case 0x5A: return "Numpad2";
        case 0x5B: return "Numpad3";
        case 0x5C: return "Numpad4";
        case 0x5D: return "Numpad5";
        case 0x5E: return "Numpad6";
        case 0x5F: return "Numpad7";
        case 0x60: return "Numpad8";
        case 0x61: return "Numpad9";
        case 0x62: return "Numpad0";
        case 0x63: return "NumpadDecimal";
        case 0x64: return "IntlBackslash";
        case 0x65: return "ContextMenu";
        case 0x67: return "NumpadEqual";
        case 0x7F: return "AudioVolumeMute";
        case 0x80: return "AudioVolumeUp";
        case 0x81: return "AudioVolumeDown";
        case 0xE0: return "ControlLeft";
        case 0xE1: return "ShiftLeft";
        case 0xE2: return "AltLeft";
        case 0xE3: return "MetaLeft";
        case 0xE4: return "ControlRight";
        case 0xE5: return "ShiftRight";
        case 0xE6: return "AltRight";
        case 0xE7: return "MetaRight";
        default: return NULL;
    }
}

static BOOL kuku_ios_dispatch_magic_keyboard_presses(NSSet<UIPress *> *presses, BOOL isDown) {
    if (!presses || presses.count == 0) return NO;
    BOOL handledAny = NO;
    if (@available(iOS 13.4, *)) {
        for (UIPress *press in presses) {
            UIKey *key = press.key;
            if (!key) continue;
            const char *domCode = kuku_ios_hid_usage_to_dom_code((NSInteger)key.keyCode);
            if (!domCode) continue;
            UIKeyModifierFlags mf = key.modifierFlags;
            BOOL ctrl = (mf & UIKeyModifierControl) != 0;
            BOOL shift = (mf & UIKeyModifierShift) != 0;
            BOOL alt = (mf & UIKeyModifierAlternate) != 0;
            BOOL meta = (mf & UIKeyModifierCommand) != 0;
            BOOL caps = (mf & UIKeyModifierAlphaShift) != 0;
            NSString *js = [NSString stringWithFormat:
                @"window.__kukuOnNativeHardwareKey&&window.__kukuOnNativeHardwareKey(\"%s\",%@,%@,%@,%@,%@,%@,%@);",
                domCode,
                isDown ? @"true" : @"false",
                @"false",
                ctrl ? @"true" : @"false",
                shift ? @"true" : @"false",
                alt ? @"true" : @"false",
                meta ? @"true" : @"false",
                caps ? @"true" : @"false"
            ];
            kuku_ios_eval_js_on_main(js);
            handledAny = YES;
        }
    }
    return handledAny;
}

@interface KukuIosIndirectTrackpadRecognizerBridge : NSObject <UIGestureRecognizerDelegate>
@property (nonatomic, weak) UIView *attachedView;
@property (nonatomic, strong) UIPinchGestureRecognizer *pinchRecognizer;
@property (nonatomic, strong) UIRotationGestureRecognizer *rotateRecognizer;
@property (nonatomic, assign) CGFloat lastPinchScale;
@property (nonatomic, assign) CGFloat lastRotationRad;
@end

@implementation KukuIosIndirectTrackpadRecognizerBridge

- (BOOL)gestureRecognizer:(UIGestureRecognizer *)gestureRecognizer
shouldRecognizeSimultaneouslyWithGestureRecognizer:(UIGestureRecognizer *)otherGestureRecognizer {
    (void)gestureRecognizer;
    (void)otherGestureRecognizer;
    return YES;
}

- (void)emitTrackpadKind:(int)kind phase:(int)phase value:(double)val targetView:(UIView *)v recognizer:(UIGestureRecognizer *)gr {
    if (!s_kuku_trackpad_capture_enabled || !v || !gr) return;
    CGPoint pt = [gr locationInView:v];
    NSString *js = [NSString stringWithFormat:
        @"window.__kukuOnNativeTrackpadGesture&&window.__kukuOnNativeTrackpadGesture(%d,%d,%.6f,0,false,%.2f,%.2f);",
        kind, phase, val, (double)pt.x, (double)pt.y
    ];
    kuku_ios_eval_js_on_main(js);
}

- (void)handleIndirectPinch:(UIPinchGestureRecognizer *)gr {
    UIView *v = self.attachedView;
    switch (gr.state) {
        case UIGestureRecognizerStateBegan:
            self.lastPinchScale = 1.0;
            [self emitTrackpadKind:1 phase:1 value:0.0 targetView:v recognizer:gr];
            break;
        case UIGestureRecognizerStateChanged: {
            CGFloat cur = gr.scale;
            CGFloat prev = self.lastPinchScale > 0.001 ? self.lastPinchScale : 1.0;
            double delta = (double)((cur - prev) / prev);
            self.lastPinchScale = cur;
            if (fabs(delta) >= 0.0005) {
                [self emitTrackpadKind:1 phase:2 value:delta targetView:v recognizer:gr];
            }
            break;
        }
        case UIGestureRecognizerStateEnded:
            self.lastPinchScale = 1.0;
            [self emitTrackpadKind:1 phase:3 value:0.0 targetView:v recognizer:gr];
            break;
        case UIGestureRecognizerStateCancelled:
        case UIGestureRecognizerStateFailed:
            self.lastPinchScale = 1.0;
            [self emitTrackpadKind:1 phase:4 value:0.0 targetView:v recognizer:gr];
            break;
        default:
            break;
    }
}

- (void)handleIndirectRotate:(UIRotationGestureRecognizer *)gr {
    UIView *v = self.attachedView;
    switch (gr.state) {
        case UIGestureRecognizerStateBegan:
            self.lastRotationRad = 0.0;
            [self emitTrackpadKind:2 phase:1 value:0.0 targetView:v recognizer:gr];
            break;
        case UIGestureRecognizerStateChanged: {
            CGFloat cur = gr.rotation;
            double deg = -(double)(cur - self.lastRotationRad) * (180.0 / M_PI);
            self.lastRotationRad = cur;
            if (fabs(deg) >= 0.02) {
                [self emitTrackpadKind:2 phase:2 value:deg targetView:v recognizer:gr];
            }
            break;
        }
        case UIGestureRecognizerStateEnded:
            self.lastRotationRad = 0.0;
            [self emitTrackpadKind:2 phase:3 value:0.0 targetView:v recognizer:gr];
            break;
        case UIGestureRecognizerStateCancelled:
        case UIGestureRecognizerStateFailed:
            self.lastRotationRad = 0.0;
            [self emitTrackpadKind:2 phase:4 value:0.0 targetView:v recognizer:gr];
            break;
        default:
            break;
    }
}

- (void)syncWithWebView:(UIView *)wv enabled:(BOOL)enabled {
    if (!wv) return;
    if (@available(iOS 13.4, *)) {
        if (self.attachedView != wv) {
            if (self.attachedView) {
                if (self.pinchRecognizer) [self.attachedView removeGestureRecognizer:self.pinchRecognizer];
                if (self.rotateRecognizer) [self.attachedView removeGestureRecognizer:self.rotateRecognizer];
            }
            self.attachedView = wv;
            UIPinchGestureRecognizer *pinch =
                [[UIPinchGestureRecognizer alloc] initWithTarget:self action:@selector(handleIndirectPinch:)];
            pinch.allowedTouchTypes = @[ @(UITouchTypeIndirectPointer) ];
            pinch.cancelsTouchesInView = NO;
            pinch.delegate = self;
            [wv addGestureRecognizer:pinch];
            self.pinchRecognizer = pinch;

            UIRotationGestureRecognizer *rot =
                [[UIRotationGestureRecognizer alloc] initWithTarget:self action:@selector(handleIndirectRotate:)];
            rot.allowedTouchTypes = @[ @(UITouchTypeIndirectPointer) ];
            rot.cancelsTouchesInView = NO;
            rot.delegate = self;
            [wv addGestureRecognizer:rot];
            self.rotateRecognizer = rot;
        }
        self.pinchRecognizer.enabled = enabled;
        self.rotateRecognizer.enabled = enabled;
    }
}

@end

static KukuIosIndirectTrackpadRecognizerBridge *kuku_ios_trackpad_bridge_singleton(void) {
    static KukuIosIndirectTrackpadRecognizerBridge *sBridge = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        sBridge = [[KukuIosIndirectTrackpadRecognizerBridge alloc] init];
    });
    return sBridge;
}

static void kuku_ios_swizzle_vc_method(Class cls, SEL sel, IMP newImp, IMP *outOrigImp) {
    Method origMethod = class_getInstanceMethod(cls, sel);
    if (!origMethod || !outOrigImp) {
        return;
    }
    const char *types = method_getTypeEncoding(origMethod);
    IMP origImp = method_getImplementation(origMethod);
    if (class_addMethod(cls, sel, newImp, types)) {
        *outOrigImp = origImp;
    } else {
        *outOrigImp = method_setImplementation(origMethod, newImp);
    }
}

static void kuku_ios_install_vc_swizzle_on_main(UIViewController *rootVC) {
    if (!rootVC) {
        return;
    }
    s_kuku_root_vc = rootVC;
    Class vcClass = [rootVC class];
    if (!vcClass) {
        return;
    }

    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        SEL selOrient = @selector(supportedInterfaceOrientations);
        IMP newOrientImp = imp_implementationWithBlock(^UIInterfaceOrientationMask(id selfObj) {
            if (selfObj == s_kuku_root_vc) {
                UIViewController *vc = (UIViewController *)selfObj;
                UIWindow *vcWin = vc.isViewLoaded ? vc.view.window : nil;
                if (kuku_ios_is_ipad_multitasking_on_main(vcWin)) {
                    return UIInterfaceOrientationMaskAll;
                }
                if (s_kuku_orientation_mode == 2 || s_kuku_orientation_mode == 3) {
                    return UIInterfaceOrientationMaskLandscape;
                }
                if (s_kuku_orientation_mode == 1 || s_kuku_orientation_mode == 4) {
                    return kuku_ios_portrait_mask_for_idiom();
                }
                return kuku_ios_full_auto_mask();
            }
            if (s_orig_supported_orientations) {
                return ((kuku_vc_orient_imp_t)(void *)s_orig_supported_orientations)(selfObj, selOrient);
            }
            return kuku_ios_full_auto_mask();
        });
        kuku_ios_swizzle_vc_method(vcClass, selOrient, newOrientImp, &s_orig_supported_orientations);

        SEL selAutorotate = @selector(shouldAutorotate);
        IMP newAutorotateImp = imp_implementationWithBlock(^BOOL(id selfObj) {
            if (selfObj == s_kuku_root_vc) {
                return YES;
            }
            if (s_orig_should_autorotate) {
                return ((kuku_vc_bool_imp_t)(void *)s_orig_should_autorotate)(selfObj, selAutorotate);
            }
            return YES;
        });
        kuku_ios_swizzle_vc_method(vcClass, selAutorotate, newAutorotateImp, &s_orig_should_autorotate);

        SEL selStatus = @selector(prefersStatusBarHidden);
        IMP newStatusImp = imp_implementationWithBlock(^BOOL(id selfObj) {
            if (selfObj == s_kuku_root_vc && s_kuku_immersive_bars) {
                return YES;
            }
            if (s_orig_prefers_status_bar_hidden) {
                return ((kuku_vc_bool_imp_t)(void *)s_orig_prefers_status_bar_hidden)(selfObj, selStatus);
            }
            return NO;
        });
        kuku_ios_swizzle_vc_method(vcClass, selStatus, newStatusImp, &s_orig_prefers_status_bar_hidden);

        SEL selHome = @selector(prefersHomeIndicatorAutoHidden);
        IMP newHomeImp = imp_implementationWithBlock(^BOOL(id selfObj) {
            if (selfObj == s_kuku_root_vc && s_kuku_immersive_bars) {
                return YES;
            }
            if (s_orig_prefers_home_indicator_auto_hidden) {
                return ((kuku_vc_bool_imp_t)(void *)s_orig_prefers_home_indicator_auto_hidden)(selfObj, selHome);
            }
            return NO;
        });
        kuku_ios_swizzle_vc_method(vcClass, selHome, newHomeImp, &s_orig_prefers_home_indicator_auto_hidden);

        SEL selEdges = @selector(preferredScreenEdgesDeferringSystemGestures);
        IMP newEdgesImp = imp_implementationWithBlock(^UIRectEdge(id selfObj) {
            if (selfObj == s_kuku_root_vc && s_kuku_immersive_bars) {
                return UIRectEdgeAll;
            }
            if (s_orig_preferred_screen_edges) {
                return ((kuku_vc_rect_edge_imp_t)(void *)s_orig_preferred_screen_edges)(selfObj, selEdges);
            }
            return UIRectEdgeNone;
        });
        kuku_ios_swizzle_vc_method(vcClass, selEdges, newEdgesImp, &s_orig_preferred_screen_edges);

        SEL selPressBegan = @selector(pressesBegan:withEvent:);
        IMP newPressBeganImp = imp_implementationWithBlock(^void(id selfObj, NSSet<UIPress *> *presses, UIPressesEvent *event) {
            if (selfObj == s_kuku_root_vc && s_kuku_hw_key_capture_enabled) {
                if (kuku_ios_dispatch_magic_keyboard_presses(presses, YES)) {
                    return;
                }
            }
            if (s_orig_presses_began) {
                ((kuku_vc_presses_imp_t)(void *)s_orig_presses_began)(selfObj, selPressBegan, presses, event);
            }
        });
        kuku_ios_swizzle_vc_method(vcClass, selPressBegan, newPressBeganImp, &s_orig_presses_began);

        SEL selPressEnded = @selector(pressesEnded:withEvent:);
        IMP newPressEndedImp = imp_implementationWithBlock(^void(id selfObj, NSSet<UIPress *> *presses, UIPressesEvent *event) {
            if (selfObj == s_kuku_root_vc && kuku_ios_dispatch_magic_keyboard_presses(presses, NO)) {
                if (s_kuku_hw_key_capture_enabled) {
                    return;
                }
            }
            if (s_orig_presses_ended) {
                ((kuku_vc_presses_imp_t)(void *)s_orig_presses_ended)(selfObj, selPressEnded, presses, event);
            }
        });
        kuku_ios_swizzle_vc_method(vcClass, selPressEnded, newPressEndedImp, &s_orig_presses_ended);

        SEL selPressCancelled = @selector(pressesCancelled:withEvent:);
        IMP newPressCancelledImp = imp_implementationWithBlock(^void(id selfObj, NSSet<UIPress *> *presses, UIPressesEvent *event) {
            if (selfObj == s_kuku_root_vc && kuku_ios_dispatch_magic_keyboard_presses(presses, NO)) {
                if (s_kuku_hw_key_capture_enabled) {
                    return;
                }
            }
            if (s_orig_presses_cancelled) {
                ((kuku_vc_presses_imp_t)(void *)s_orig_presses_cancelled)(selfObj, selPressCancelled, presses, event);
            }
        });
        kuku_ios_swizzle_vc_method(vcClass, selPressCancelled, newPressCancelledImp, &s_orig_presses_cancelled);
    });
}

static UIInterfaceOrientationMask kuku_ios_allowed_mask_for_current_mode(UIWindow *win) {
    if (kuku_ios_is_ipad_multitasking_on_main(win)) {
        return UIInterfaceOrientationMaskAll;
    }
    if (s_kuku_orientation_mode == 2 || s_kuku_orientation_mode == 3) {
        return UIInterfaceOrientationMaskLandscape;
    }
    if (s_kuku_orientation_mode == 1 || s_kuku_orientation_mode == 4) {
        return kuku_ios_portrait_mask_for_idiom();
    }
    return kuku_ios_full_auto_mask();
}

static void kuku_ios_schedule_restore_geometry_mask_on_main(NSUInteger gen) {
    if (@available(iOS 16.0, *)) {
        dispatch_after(
            dispatch_time(DISPATCH_TIME_NOW, 420 * (int64_t)NSEC_PER_MSEC),
            dispatch_get_main_queue(),
            ^{
                if (gen != s_kuku_orient_generation) {
                    return;
                }
                UIWindow *win = kuku_ios_find_key_window_on_main();
                UIViewController *rootVC = win.rootViewController;
                UIWindowScene *ws = win.windowScene;
                if (!rootVC || !ws) {
                    return;
                }
                [rootVC setNeedsUpdateOfSupportedInterfaceOrientations];
                if (kuku_ios_is_ipad_multitasking_on_main(win)) {
                    return;
                }
                if ([UIDevice currentDevice].userInterfaceIdiom == UIUserInterfaceIdiomPad &&
                    s_kuku_orientation_mode == 0) {
                    return;
                }
                UIInterfaceOrientationMask allowed = kuku_ios_allowed_mask_for_current_mode(win);
                UIWindowSceneGeometryPreferencesIOS *prefs =
                    [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:allowed];
                [ws requestGeometryUpdateWithPreferences:prefs
                                            errorHandler:^(NSError * _Nonnull error) {
                    (void)error;
                }];
                kuku_ios_schedule_webview_viewport_sync_on_main(YES);
            }
        );
    }
}

static void kuku_ios_on_device_orientation_did_change_on_main(void) {
    UIWindow *win = kuku_ios_find_key_window_on_main();
    UIViewController *rootVC = win.rootViewController;
    if (!rootVC) {
        return;
    }
    kuku_ios_install_vc_swizzle_on_main(rootVC);

    UIDevice *dev = [UIDevice currentDevice];
    BOOL isPad = (dev.userInterfaceIdiom == UIUserInterfaceIdiomPad);
    UIDeviceOrientation phys = dev.orientation;
    UIWindowScene *ws = win.windowScene;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    UIInterfaceOrientation curScene = ws ? ws.interfaceOrientation : UIInterfaceOrientationUnknown;
#pragma clang diagnostic pop
    if (curScene != UIInterfaceOrientationUnknown && curScene != s_kuku_last_scene_orient) {
        s_kuku_last_scene_orient = curScene;
        kuku_ios_eval_js_on_main(@"window.dispatchEvent(new Event('orientationchange'));");
    }

    if (kuku_ios_is_ipad_multitasking_on_main(win)) {
        if (@available(iOS 16.0, *)) {
            [rootVC setNeedsUpdateOfSupportedInterfaceOrientations];
        }
        return;
    }

    if (phys != UIDeviceOrientationPortrait &&
        phys != UIDeviceOrientationPortraitUpsideDown &&
        phys != UIDeviceOrientationLandscapeLeft &&
        phys != UIDeviceOrientationLandscapeRight) {
        return;
    }

    if (s_kuku_orientation_mode == 3) {
        BOOL isPhysPortrait =
            (phys == UIDeviceOrientationPortrait ||
             (isPad && phys == UIDeviceOrientationPortraitUpsideDown));
        BOOL wasInitialPortrait =
            (s_kuku_temp_initial_phys_orient == UIDeviceOrientationPortrait ||
             (isPad && s_kuku_temp_initial_phys_orient == UIDeviceOrientationPortraitUpsideDown));
        BOOL alignedLandscape =
            (phys == UIDeviceOrientationLandscapeLeft || phys == UIDeviceOrientationLandscapeRight);
        BOOL pickedUpUprightFromFlat = (!wasInitialPortrait && isPhysPortrait);
        if (alignedLandscape || pickedUpUprightFromFlat) {
            s_kuku_orientation_mode = 0;
            s_kuku_temp_initial_phys_orient = UIDeviceOrientationUnknown;
        }
    } else if (s_kuku_orientation_mode == 4) {
        BOOL alignedPortrait =
            (phys == UIDeviceOrientationPortrait ||
             (isPad && phys == UIDeviceOrientationPortraitUpsideDown));
        BOOL flippedToOppositeLandscape =
            (phys != s_kuku_temp_initial_phys_orient &&
             (phys == UIDeviceOrientationLandscapeLeft || phys == UIDeviceOrientationLandscapeRight));
        if (alignedPortrait || flippedToOppositeLandscape) {
            s_kuku_orientation_mode = 0;
            s_kuku_temp_initial_phys_orient = UIDeviceOrientationUnknown;
        }
    }

    if (isPad && s_kuku_orientation_mode == 0) {
        if (@available(iOS 16.0, *)) {
            [rootVC setNeedsUpdateOfSupportedInterfaceOrientations];
        }
        return;
    }

    UIInterfaceOrientation desiredInterface = UIInterfaceOrientationUnknown;
    UIInterfaceOrientationMask desiredStepMask = 0;
    if (phys == UIDeviceOrientationLandscapeLeft) {
        // Device top rotated LEFT (+90° CCW) -> UIInterfaceOrientationLandscapeRight
        desiredInterface = UIInterfaceOrientationLandscapeRight;
        desiredStepMask = UIInterfaceOrientationMaskLandscapeRight;
    } else if (phys == UIDeviceOrientationLandscapeRight) {
        // Device top rotated RIGHT (-90° CW) -> UIInterfaceOrientationLandscapeLeft
        desiredInterface = UIInterfaceOrientationLandscapeLeft;
        desiredStepMask = UIInterfaceOrientationMaskLandscapeLeft;
    } else if (phys == UIDeviceOrientationPortrait) {
        desiredInterface = UIInterfaceOrientationPortrait;
        desiredStepMask = UIInterfaceOrientationMaskPortrait;
    } else if (phys == UIDeviceOrientationPortraitUpsideDown && isPad) {
        desiredInterface = UIInterfaceOrientationPortraitUpsideDown;
        desiredStepMask = UIInterfaceOrientationMaskPortraitUpsideDown;
    }

    UIInterfaceOrientationMask allowedMask = kuku_ios_allowed_mask_for_current_mode(win);
    if ((allowedMask & desiredStepMask) == 0 || desiredStepMask == 0) {
        if (@available(iOS 16.0, *)) {
            [rootVC setNeedsUpdateOfSupportedInterfaceOrientations];
        }
        return;
    }

    NSUInteger gen = ++s_kuku_orient_generation;
    if (@available(iOS 16.0, *)) {
        [rootVC setNeedsUpdateOfSupportedInterfaceOrientations];
        if (ws && curScene != desiredInterface) {
            UIWindowSceneGeometryPreferencesIOS *prefs =
                [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:desiredStepMask];
            [ws requestGeometryUpdateWithPreferences:prefs
                                        errorHandler:^(NSError * _Nonnull error) {
                (void)error;
            }];
            kuku_ios_schedule_restore_geometry_mask_on_main(gen);
        } else if (ws) {
            UIWindowSceneGeometryPreferencesIOS *prefs =
                [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:allowedMask];
            [ws requestGeometryUpdateWithPreferences:prefs
                                        errorHandler:^(NSError * _Nonnull error) {
                (void)error;
            }];
        }
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        [UIViewController attemptRotationToDeviceOrientation];
#pragma clang diagnostic pop
    }
    kuku_ios_schedule_webview_viewport_sync_on_main(YES);
    dispatch_after(
        dispatch_time(DISPATCH_TIME_NOW, 160 * (int64_t)NSEC_PER_MSEC),
        dispatch_get_main_queue(),
        ^{
            kuku_ios_eval_js_on_main(@"window.dispatchEvent(new Event('orientationchange'));");
        }
    );
}

static void kuku_ios_apply_orientation_on_main(NSInteger prevMode) {
    (void)kuku_ios_suppress_wk_input_accessory_on_main();
    (void)kuku_ios_configure_webview_full_bleed_on_main();
    UIWindow *win = kuku_ios_find_key_window_on_main();
    UIViewController *rootVC = win.rootViewController;
    if (!rootVC) {
        return;
    }
    kuku_ios_install_vc_swizzle_on_main(rootVC);

    UIWindowScene *ws = win.windowScene;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    UIInterfaceOrientation curSceneOrient = ws ? ws.interfaceOrientation : UIInterfaceOrientationUnknown;
#pragma clang diagnostic pop
    if (curSceneOrient != UIInterfaceOrientationUnknown && curSceneOrient != s_kuku_last_scene_orient) {
        s_kuku_last_scene_orient = curSceneOrient;
        kuku_ios_eval_js_on_main(@"window.dispatchEvent(new Event('orientationchange'));");
    } else if (curSceneOrient != UIInterfaceOrientationUnknown) {
        s_kuku_last_scene_orient = curSceneOrient;
    }

    if (kuku_ios_is_ipad_multitasking_on_main(win)) {
        if (@available(iOS 16.0, *)) {
            [rootVC setNeedsUpdateOfSupportedInterfaceOrientations];
        }
        return;
    }

    NSUInteger gen = ++s_kuku_orient_generation;
    UIDevice *dev = [UIDevice currentDevice];
    BOOL isPad = (dev.userInterfaceIdiom == UIUserInterfaceIdiomPad);
    UIDeviceOrientation physOrient = dev.orientation;
    BOOL physicallySideways =
        (physOrient == UIDeviceOrientationLandscapeLeft ||
         physOrient == UIDeviceOrientationLandscapeRight);

    if (s_kuku_orientation_mode == 3 && physicallySideways) {
        // User is already physically holding iPhone/iPad sideways with Auto-Rotate ON ->
        // enter full `AUTO` immediately so `0°`, `+90°`, and `-90°` all work without delay.
        s_kuku_orientation_mode = 0;
        s_kuku_temp_initial_phys_orient = UIDeviceOrientationUnknown;
    }

    BOOL wasLandscapeOverride = (prevMode == 2 || prevMode == 3);
    BOOL shouldSnapPhoneBackToPortrait =
        (s_kuku_orientation_mode == 0)
        && wasLandscapeOverride
        && (dev.userInterfaceIdiom == UIUserInterfaceIdiomPhone)
        && UIInterfaceOrientationIsLandscape(curSceneOrient)
        && !physicallySideways;

    UIInterfaceOrientationMask targetMask = kuku_ios_allowed_mask_for_current_mode(win);
    UIInterfaceOrientationMask portraitMask = kuku_ios_portrait_mask_for_idiom();
    UIInterfaceOrientationMask portraitStepMask = portraitMask;
    if (isPad) {
        if (physOrient == UIDeviceOrientationPortraitUpsideDown) {
            portraitStepMask = UIInterfaceOrientationMaskPortraitUpsideDown;
        } else if (physOrient == UIDeviceOrientationPortrait) {
            portraitStepMask = UIInterfaceOrientationMaskPortrait;
        }
    }
    UIInterfaceOrientationMask landscapeStepMask = UIInterfaceOrientationMaskLandscape;
    if (physOrient == UIDeviceOrientationLandscapeRight) {
        landscapeStepMask = UIInterfaceOrientationMaskLandscapeLeft;
    } else if (physOrient == UIDeviceOrientationLandscapeLeft) {
        landscapeStepMask = UIInterfaceOrientationMaskLandscapeRight;
    }

    if (@available(iOS 16.0, *)) {
        [rootVC setNeedsUpdateOfSupportedInterfaceOrientations];
        if (s_kuku_orientation_mode == 2 || s_kuku_orientation_mode == 3) {
            if (ws) {
                UIWindowSceneGeometryPreferencesIOS *prefs =
                    [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:landscapeStepMask];
                [ws requestGeometryUpdateWithPreferences:prefs
                                            errorHandler:^(NSError * _Nonnull error) {
                    (void)error;
                }];
                if (landscapeStepMask != UIInterfaceOrientationMaskLandscape) {
                    kuku_ios_schedule_restore_geometry_mask_on_main(gen);
                }
            }
        } else if (s_kuku_orientation_mode == 1 || s_kuku_orientation_mode == 4) {
            if (ws) {
                UIWindowSceneGeometryPreferencesIOS *prefs =
                    [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:portraitStepMask];
                [ws requestGeometryUpdateWithPreferences:prefs
                                            errorHandler:^(NSError * _Nonnull error) {
                    (void)error;
                }];
                if (portraitStepMask != portraitMask) {
                    kuku_ios_schedule_restore_geometry_mask_on_main(gen);
                }
            }
            if (s_kuku_orientation_mode == 4 && !physicallySideways) {
                // Device is already upright/flat: after snapping back to Portrait, immediately
                // release `TEMP_PORTRAIT -> AUTO` and restore auto geometry preferences
                // so subsequent `+90°` and `-90°` physical rotations work freely!
                dispatch_after(
                    dispatch_time(DISPATCH_TIME_NOW, 420 * (int64_t)NSEC_PER_MSEC),
                    dispatch_get_main_queue(),
                    ^{
                        if (gen != s_kuku_orient_generation || s_kuku_orientation_mode != 4) {
                            return;
                        }
                        s_kuku_orientation_mode = 0;
                        s_kuku_temp_initial_phys_orient = UIDeviceOrientationUnknown;
                        UIWindow *w2 = kuku_ios_find_key_window_on_main();
                        UIViewController *vc2 = w2.rootViewController;
                        UIWindowScene *ws2 = w2.windowScene;
                        if (vc2) {
                            [vc2 setNeedsUpdateOfSupportedInterfaceOrientations];
                        }
                        if (ws2 && !kuku_ios_is_ipad_multitasking_on_main(w2) &&
                            [UIDevice currentDevice].userInterfaceIdiom != UIUserInterfaceIdiomPad) {
                            UIWindowSceneGeometryPreferencesIOS *autoPrefs =
                                [[UIWindowSceneGeometryPreferencesIOS alloc]
                                    initWithInterfaceOrientations:kuku_ios_full_auto_mask()];
                            [ws2 requestGeometryUpdateWithPreferences:autoPrefs
                                                         errorHandler:^(NSError * _Nonnull error) {
                                (void)error;
                            }];
                            kuku_ios_schedule_webview_viewport_sync_on_main(YES);
                        }
                    }
                );
            }
        } else if (ws && !isPad) {
            if (shouldSnapPhoneBackToPortrait) {
                UIWindowSceneGeometryPreferencesIOS *prefs =
                    [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:UIInterfaceOrientationMaskPortrait];
                [ws requestGeometryUpdateWithPreferences:prefs
                                            errorHandler:^(NSError * _Nonnull error) {
                    (void)error;
                }];
                // Clear iOS 16+ sticky `Portrait` geometry preference after 420ms (post-animation)
                // so future physical `+90°` and `-90°` rotations are never blocked!
                kuku_ios_schedule_restore_geometry_mask_on_main(gen);
            } else if (physicallySideways) {
                UIWindowSceneGeometryPreferencesIOS *prefs =
                    [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:landscapeStepMask];
                [ws requestGeometryUpdateWithPreferences:prefs
                                            errorHandler:^(NSError * _Nonnull error) {
                    (void)error;
                }];
                kuku_ios_schedule_restore_geometry_mask_on_main(gen);
            } else {
                UIWindowSceneGeometryPreferencesIOS *prefs =
                    [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:targetMask];
                [ws requestGeometryUpdateWithPreferences:prefs
                                            errorHandler:^(NSError * _Nonnull error) {
                    (void)error;
                }];
            }
        }
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        if (!(isPad && s_kuku_orientation_mode == 0)) {
            [UIViewController attemptRotationToDeviceOrientation];
        }
        NSNumber *orientNum = nil;
        if ((s_kuku_orientation_mode == 2 || s_kuku_orientation_mode == 3)
            && !UIInterfaceOrientationIsLandscape(curSceneOrient)) {
            UIInterfaceOrientation targetLand =
                (physOrient == UIDeviceOrientationLandscapeRight)
                    ? UIInterfaceOrientationLandscapeLeft
                    : UIInterfaceOrientationLandscapeRight;
            orientNum = @(targetLand);
        } else if (((s_kuku_orientation_mode == 1 || s_kuku_orientation_mode == 4)
                    && !(curSceneOrient == UIInterfaceOrientationPortrait ||
                         (isPad && curSceneOrient == UIInterfaceOrientationPortraitUpsideDown)))
                   || shouldSnapPhoneBackToPortrait) {
            UIInterfaceOrientation targetPort =
                (isPad && physOrient == UIDeviceOrientationPortraitUpsideDown)
                    ? UIInterfaceOrientationPortraitUpsideDown
                    : UIInterfaceOrientationPortrait;
            orientNum = @(targetPort);
        }
        if (orientNum) {
            @try {
                [dev setValue:orientNum forKey:@"orientation"];
            } @catch (NSException * __unused ex) {
            }
            [UIViewController attemptRotationToDeviceOrientation];
        }
        if (s_kuku_orientation_mode == 4 && !physicallySideways) {
            dispatch_after(
                dispatch_time(DISPATCH_TIME_NOW, 420 * (int64_t)NSEC_PER_MSEC),
                dispatch_get_main_queue(),
                ^{
                    if (gen != s_kuku_orient_generation || s_kuku_orientation_mode != 4) {
                        return;
                    }
                    s_kuku_orientation_mode = 0;
                    s_kuku_temp_initial_phys_orient = UIDeviceOrientationUnknown;
                    UIWindow *w2 = kuku_ios_find_key_window_on_main();
                    if (!kuku_ios_is_ipad_multitasking_on_main(w2) &&
                        [UIDevice currentDevice].userInterfaceIdiom != UIUserInterfaceIdiomPad) {
                        [UIViewController attemptRotationToDeviceOrientation];
                        kuku_ios_schedule_webview_viewport_sync_on_main(YES);
                    }
                }
            );
        }
#pragma clang diagnostic pop
    }
    kuku_ios_schedule_webview_viewport_sync_on_main(YES);
}

static void kuku_ios_apply_immersive_on_main(void) {
    (void)kuku_ios_suppress_wk_input_accessory_on_main();
    (void)kuku_ios_configure_webview_full_bleed_on_main();
    UIWindow *win = kuku_ios_find_key_window_on_main();
    UIViewController *rootVC = win.rootViewController;
    if (!rootVC) {
        return;
    }
    kuku_ios_install_vc_swizzle_on_main(rootVC);
    [rootVC setNeedsStatusBarAppearanceUpdate];
    [rootVC setNeedsUpdateOfHomeIndicatorAutoHidden];
    [rootVC setNeedsUpdateOfScreenEdgesDeferringSystemGestures];
    kuku_ios_schedule_webview_viewport_sync_on_main(YES);
}

static BOOL kuku_ios_configure_webview_full_bleed_on_main(void) {
    UIView *webView = kuku_ios_find_active_wkwebview_on_main();
    if (!webView) {
        return NO;
    }
    UIScrollView *scrollView = nil;
    SEL svSel = NSSelectorFromString(@"scrollView");
    if ([webView respondsToSelector:svSel]) {
        IMP imp = [webView methodForSelector:svSel];
        if (imp) {
            typedef UIScrollView *(*kuku_wk_scrollview_imp_t)(id, SEL);
            UIScrollView *candidate = ((kuku_wk_scrollview_imp_t)(void *)imp)(webView, svSel);
            if (candidate && [candidate isKindOfClass:[UIScrollView class]]) {
                scrollView = candidate;
                if (@available(iOS 11.0, *)) {
                    scrollView.contentInsetAdjustmentBehavior = UIScrollViewContentInsetAdjustmentNever;
                }
                scrollView.contentInset = UIEdgeInsetsZero;
                scrollView.scrollIndicatorInsets = UIEdgeInsetsZero;
                if (@available(iOS 13.0, *)) {
                    scrollView.automaticallyAdjustsScrollIndicatorInsets = NO;
                }
                if (scrollView.contentOffset.y != 0.0 || scrollView.contentOffset.x != 0.0) {
                    [scrollView setContentOffset:CGPointZero animated:NO];
                }
            }
        }
    }
    UIView *superview = webView.superview;
    if (superview) {
        BOOL hasAutoLayoutConstraint = NO;
        for (NSLayoutConstraint *c in superview.constraints) {
            if (c.firstItem == webView || c.secondItem == webView) {
                hasAutoLayoutConstraint = YES;
                break;
            }
        }
        if (!hasAutoLayoutConstraint) {
            webView.translatesAutoresizingMaskIntoConstraints = YES;
            webView.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        }
        if (!CGRectEqualToRect(webView.frame, superview.bounds)) {
            webView.frame = superview.bounds;
        }
    }
    [webView setNeedsLayout];
    [webView layoutIfNeeded];
    if (scrollView && (scrollView.contentOffset.y != 0.0 || scrollView.contentOffset.x != 0.0)) {
        [scrollView setContentOffset:CGPointZero animated:NO];
    }
    return YES;
}

static void kuku_ios_schedule_webview_viewport_sync_on_main(BOOL dispatchResizeJs) {
    NSUInteger syncGen = ++s_kuku_viewport_sync_generation;
    static const int64_t kSyncDelaysMs[2] = { 160, 450 };
    for (size_t i = 0; i < 2; i++) {
        int64_t delayMs = kSyncDelaysMs[i];
        dispatch_after(
            dispatch_time(DISPATCH_TIME_NOW, delayMs * (int64_t)NSEC_PER_MSEC),
            dispatch_get_main_queue(),
            ^{
                if (syncGen != s_kuku_viewport_sync_generation) {
                    return;
                }
                (void)kuku_ios_configure_webview_full_bleed_on_main();
                if (dispatchResizeJs) {
                    kuku_ios_eval_js_on_main(@"window.dispatchEvent(new Event('resize'));");
                }
            }
        );
    }
}

static void kuku_ios_reapply_display_state_on_main(void) {
    (void)kuku_ios_suppress_wk_input_accessory_on_main();
    (void)kuku_ios_configure_webview_full_bleed_on_main();
    if (s_kuku_orientation_mode != 0) {
        kuku_ios_apply_orientation_on_main(s_kuku_orientation_mode);
    }
    if (s_kuku_immersive_bars) {
        kuku_ios_apply_immersive_on_main();
    }
    kuku_ios_schedule_webview_viewport_sync_on_main(YES);
}

bool kuku_ios_set_screen_orientation(const char *orientation_utf8) {
    NSInteger nextMode = 0;
    if (orientation_utf8 != NULL) {
        if (strcasecmp(orientation_utf8, "auto_landscape") == 0 ||
            strcasecmp(orientation_utf8, "manual_landscape") == 0) {
            nextMode = 3;
        } else if (strcasecmp(orientation_utf8, "manual_portrait") == 0) {
            nextMode = 4;
        } else if (strcasecmp(orientation_utf8, "landscape") == 0) {
            nextMode = 2;
        } else if (strcasecmp(orientation_utf8, "portrait") == 0) {
            nextMode = 1;
        } else {
            nextMode = 0;
        }
    }
    kuku_run_on_main_async(^{
        kuku_ios_register_lifecycle_observers_on_main();
        NSInteger prevMode = s_kuku_orientation_mode;
        s_kuku_orientation_mode = nextMode;
        if (nextMode == 3 || nextMode == 4) {
            s_kuku_temp_initial_phys_orient = [UIDevice currentDevice].orientation;
        } else {
            s_kuku_temp_initial_phys_orient = UIDeviceOrientationUnknown;
        }
        kuku_ios_apply_orientation_on_main(prevMode);
    });
    return orientation_utf8 != NULL;
}

void kuku_ios_set_immersive_system_bars(bool immersive) {
    BOOL nextImmersive = immersive ? YES : NO;
    kuku_run_on_main_async(^{
        kuku_ios_register_lifecycle_observers_on_main();
        s_kuku_immersive_bars = nextImmersive;
        kuku_ios_apply_immersive_on_main();
    });
}

void kuku_ios_set_hardware_key_capture(bool enabled) {
    BOOL nextEnabled = enabled ? YES : NO;
    kuku_run_on_main_async(^{
        kuku_ios_register_lifecycle_observers_on_main();
        s_kuku_hw_key_capture_enabled = nextEnabled;
        UIWindow *win = kuku_ios_find_key_window_on_main();
        UIViewController *rootVC = win.rootViewController;
        if (rootVC) {
            kuku_ios_install_vc_swizzle_on_main(rootVC);
        }
    });
}

void kuku_ios_set_trackpad_gesture_capture(bool enabled) {
    BOOL nextEnabled = enabled ? YES : NO;
    kuku_run_on_main_async(^{
        kuku_ios_register_lifecycle_observers_on_main();
        s_kuku_trackpad_capture_enabled = nextEnabled;
        UIWindow *win = kuku_ios_find_key_window_on_main();
        UIViewController *rootVC = win.rootViewController;
        if (rootVC) {
            kuku_ios_install_vc_swizzle_on_main(rootVC);
        }
        UIView *wv = kuku_ios_find_active_wkwebview_on_main();
        if (wv) {
            [kuku_ios_trackpad_bridge_singleton() syncWithWebView:wv enabled:nextEnabled];
        }
    });
}

size_t kuku_ios_main_bundle_id(char *out_buf, size_t cap) {
    if (out_buf == NULL || cap == 0) {
        return 0;
    }
    out_buf[0] = '\0';
    NSString *bid = [[NSBundle mainBundle] bundleIdentifier];
    if (bid == nil || [bid length] == 0) {
        return 0;
    }
    const char *utf8 = [bid UTF8String];
    if (utf8 == NULL) {
        return 0;
    }
    size_t n = strnlen(utf8, cap - 1);
    memcpy(out_buf, utf8, n);
    out_buf[n] = '\0';
    return n;
}
