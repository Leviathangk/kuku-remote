#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <IOSurface/IOSurface.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#include <dlfcn.h>
#include <mach/mach_time.h>
#include <math.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <time.h>

extern int CGSCurrentCursorSeed(void) __attribute__((weak_import));

#define KUKU_H264_RING_CAP 32
#define KUKU_MAX_DIRTY_MASK_BYTES 1024
#define KUKU_AUDIO_PCM_RING_CAP 32
#define KUKU_AUDIO_FRAME_SAMPLES 480
#define KUKU_AUDIO_PCM_LEN 960

typedef struct {
    uint8_t *data;
    size_t len;
    uint32_t width;
    uint32_t height;
    uint32_t seq;
    uint8_t isKey;
    uint8_t isHevc;
    uint8_t dirtyGridCols;
    uint16_t dirtyMaskLen;
    uint8_t dirtyMask[KUKU_MAX_DIRTY_MASK_BYTES];
} KukuH264Slot;

@class KukuMacCaptureOutput;

typedef struct {
    os_unfair_lock lock;
    BOOL alive;
    CFTypeRef retainedCap;
} KukuVtCallbackBox;

int kuku_macos_wake_display(void);

@interface KukuMacCaptureOutput : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    os_unfair_lock _lock;
    uint8_t *_rgbaBuf;
    size_t _rgbaCap;
    uint32_t _width;
    uint32_t _height;
    uint32_t _seq;
    BOOL _active;
    uint64_t _streamGen;
    uint32_t _displayId;
    uint32_t _srcDisplayW;
    uint32_t _srcDisplayH;
    uint32_t _configuredOutW;
    uint32_t _configuredOutH;
    uint32_t _maxShortEdge;
    uint32_t _targetFps;
    uint32_t _streamCfgFps;
    uint64_t _lastStreamFpsUpdateNs;
    BOOL _downwardFpsPending;
    BOOL _fpsExplicitlySet;
    SCStream *_stream;
    SCContentFilter *_activeFilter;
    void *_legacyCgStream;
    dispatch_source_t _legacyFallbackTimer;
    NSSet<NSNumber *> *_excludedWindowIds;
    uint64_t _checkedExclusionGen;
    uint64_t _checkedMacos12AppGen;
    uint64_t _lastMacos12PidScanNs;
    NSSet<NSNumber *> *_macos12KnownOnScreenPids;
    uint64_t _exclusionBackoffUntilNs;
    uint32_t _exclusionFailStreak;
    uint64_t _lastPollNs;
    uint64_t _rgbaSubscriberUntilNs;
    uint32_t _rgbaCacheH264Seq;
    BOOL _filterRefreshPending;
    dispatch_semaphore_t _firstFrameSem;
    dispatch_queue_t _lifecycleQueue;
    dispatch_queue_t _sampleQueue;
    dispatch_queue_t _encodeQueue;
    os_unfair_lock _encodeSlotLock;
    CVPixelBufferRef _pendingEncodePb;
    BOOL _pendingEncodeForceKey;
    BOOL _pendingEncodeWantHevc;
    uint32_t _pendingEncodeTargetFps;
    uint32_t _pendingEncodeDesiredBps;
    BOOL _encodeWorkerScheduled;
    CVPixelBufferRef _lastPixelBuf;

    // Zero-copy SCStream CVImageBuffer -> VideoToolbox HEVC/H.264 hardware pipeline
    pthread_mutex_t _vtFlushMutex;
    os_unfair_lock _vtLock;
    VTCompressionSessionRef _vtSession;
    KukuVtCallbackBox *_vtBox;
    BOOL _invalidated;
    uint32_t _vtWidth;
    uint32_t _vtHeight;
    uint32_t _vtFps;
    uint32_t _vtBitrateBps;
    uint32_t _desiredBitrateBps;
    float _vtSpatialQuality;
    float _desiredSpatialQuality;
    uint8_t _vtQpMin;
    uint8_t _vtQpMax;
    BOOL _vtQualityApplied;
    BOOL _vtStrictCapActive;
    uint64_t _vtAboveHighBpsSinceNs;
    uint8_t _desiredQpMin;
    uint8_t _desiredQpMax;
    int64_t _vtFrameIndex;
    int64_t _lastVtPtsUs;
    uint64_t _lastVtEncodeNs;
    BOOL _preferH264;
    BOOL _preferHevc;
    BOOL _vtIsHevc;
    BOOL _forceKeyframe;
    BOOL _awaitingKeyframe;
    BOOL _idrDispatchPending;
    BOOL _lastIdrIsHevc;
    uint64_t _lastIdrEmitNs;
    uint64_t _lastOverflowIdrNs;
    uint8_t _idleSettleLeft;
    CGPoint _lastCursorPt;
    int _lastCursorSeed;
    uint32_t _pendingDirtyW;
    uint32_t _pendingDirtyH;
    BOOL _pendingDirtyAll;
    uint8_t _pendingDirtyMask[KUKU_MAX_DIRTY_MASK_BYTES];
    KukuH264Slot _h264Ring[KUKU_H264_RING_CAP];
    size_t _h264Head;
    size_t _h264Count;
    uint32_t _h264Seq;
    uint32_t _highestTakenSeq;
}
- (void)clearH264RingLocked;
- (void)copyPixelBufferToRgbaCache:(CVPixelBufferRef)imageBuf;
- (void)pushVideoAnnexB:(uint8_t *)bytes len:(size_t)len width:(uint32_t)w height:(uint32_t)h isKey:(uint8_t)isKey isHevc:(uint8_t)isHevc;
- (BOOL)encodePixelBuffer:(CVPixelBufferRef)imageBuf forceKey:(BOOL)forceKey wantHevc:(BOOL)wantHevc targetFps:(uint32_t)targetFps desiredBps:(uint32_t)desiredBps;
- (void)enqueueEncodePixelBuffer:(CVPixelBufferRef)imageBuf forceKey:(BOOL)forceKey wantHevc:(BOOL)wantHevc targetFps:(uint32_t)targetFps desiredBps:(uint32_t)desiredBps;
- (void)ingestScreenSampleBuffer:(CMSampleBufferRef)sampleBuffer fromStream:(SCStream *)stream;
- (void)ingestLegacyPixelBuffer:(CVPixelBufferRef)imageBuf;
- (void)teardownVtSession;
- (void)teardownVtSessionWithPermanentInvalidation:(BOOL)permanent;
@end

static void kuku_compute_scstream_dims(
    uint32_t srcW,
    uint32_t srcH,
    uint32_t maxShortEdge,
    BOOL preferHevc,
    uint32_t *outW,
    uint32_t *outH
) {
    (void)preferHevc;
    uint32_t w = srcW > 0 ? srcW : 1280;
    uint32_t h = srcH > 0 ? srcH : 720;
    uint32_t srcShort = w < h ? w : h;
    uint32_t srcLong = w > h ? w : h;
    // Allow full 4096-px silicon ceiling for BOTH HEVC and H.264 when `maxShortEdge == 0`
    // (`Original` / Direct LAN) so Windows & Android H.264 controllers stream native 4K Retina!
    uint32_t maxLongEdge = 4096u;
    if (maxShortEdge > 0) {
        uint32_t effShort = maxShortEdge < 720u ? 720u : (maxShortEdge > 4096u ? 4096u : maxShortEdge);
        if (effShort >= 1440u && srcShort <= 1600u && srcLong <= 2560u) {
            uint32_t preserveW = (w & ~1u);
            uint32_t preserveH = (h & ~1u);
            if (preserveW < 240u) preserveW = 240u;
            if (preserveH < 240u) preserveH = 240u;
            *outW = preserveW;
            *outH = preserveH;
            return;
        }
        uint64_t boundLong = (effShort <= 1088u)
            ? (((uint64_t)effShort * 16ULL) / 9ULL)
            : (((uint64_t)effShort * 22ULL) / 9ULL);
        if (boundLong < (uint64_t)effShort) {
            boundLong = (uint64_t)effShort;
        }
        uint64_t longCeil = (effShort <= 1088u) ? 1920ULL : 4096ULL;
        if (boundLong > longCeil) {
            boundLong = longCeil;
        }
        maxLongEdge = (uint32_t)boundLong;
        maxShortEdge = effShort;
    }
    uint32_t longEdge = w > h ? w : h;
    if (longEdge > maxLongEdge && longEdge > 0) {
        double scale = (double)maxLongEdge / (double)longEdge;
        w = (uint32_t)llround((double)w * scale);
        h = (uint32_t)llround((double)h * scale);
    }
    if (maxShortEdge > 0) {
        uint32_t shortEdge = w < h ? w : h;
        if (shortEdge > maxShortEdge && shortEdge > 0) {
            double scale = (double)maxShortEdge / (double)shortEdge;
            w = (uint32_t)llround((double)w * scale);
            h = (uint32_t)llround((double)h * scale);
        }
    }
    w = (w & ~1u);
    h = (h & ~1u);
    if (w < 240) w = 240;
    if (h < 240) h = 240;
    *outW = w;
    *outH = h;
}

typedef const void *KukuCGDisplayStreamRef;
typedef void (^KukuCGDisplayStreamFrameHandler)(
    int32_t status,
    uint64_t displayTime,
    IOSurfaceRef _Nullable frameSurface,
    const void * _Nullable updateRef
);
typedef KukuCGDisplayStreamRef _Nullable (*KukuCGDisplayStreamCreateFn)(
    uint32_t display,
    size_t outputWidth,
    size_t outputHeight,
    int32_t pixelFormat,
    CFDictionaryRef _Nullable properties,
    dispatch_queue_t queue,
    KukuCGDisplayStreamFrameHandler _Nullable handler
);
typedef int32_t (*KukuCGDisplayStreamOpFn)(KukuCGDisplayStreamRef stream);

static void kuku_stop_legacy_cgstream(void * _Nullable streamPtr, dispatch_source_t _Nullable fallbackTimer) {
    if (streamPtr != NULL) {
        KukuCGDisplayStreamOpFn stopFn = (KukuCGDisplayStreamOpFn)dlsym(RTLD_DEFAULT, "CGDisplayStreamStop");
        if (stopFn != NULL) {
            stopFn((KukuCGDisplayStreamRef)streamPtr);
        }
        CFRelease((CFTypeRef)streamPtr);
    }
    if (fallbackTimer != nil) {
        dispatch_source_cancel(fallbackTimer);
    }
}

static inline BOOL kuku_macos_at_least(NSInteger major) {
    NSOperatingSystemVersion v = { major, 0, 0 };
    return [[NSProcessInfo processInfo] isOperatingSystemAtLeastVersion:v];
}

static void kuku_capture_single_shot_if_available(
    SCContentFilter * _Nullable filter,
    SCStreamConfiguration * _Nullable cfg,
    void (^handler)(CMSampleBufferRef _Nullable sample, NSError * _Nullable err)
) {
    if (!filter || !cfg || !kuku_macos_at_least(14)) {
        handler(NULL, [NSError errorWithDomain:@"KuKuCapture" code:-1 userInfo:nil]);
        return;
    }
    Class shotCls = NSClassFromString(@"SCScreenshotManager");
    SEL shotSel = @selector(captureSampleBufferWithFilter:configuration:completionHandler:);
    if (shotCls != Nil && [shotCls respondsToSelector:shotSel]) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunguarded-availability-new"
        [SCScreenshotManager captureSampleBufferWithFilter:filter configuration:cfg completionHandler:handler];
#pragma clang diagnostic pop
    } else {
        handler(NULL, [NSError errorWithDomain:@"KuKuCapture" code:-2 userInfo:nil]);
    }
}

static SCStreamConfiguration *kuku_build_scstream_config(
    uint32_t width,
    uint32_t height,
    uint32_t fps,
    BOOL showCursor,
    BOOL useNv12
) {
    SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
    cfg.width = width;
    cfg.height = height;
    cfg.pixelFormat = useNv12
        ? kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        : kCVPixelFormatType_32BGRA;
    cfg.colorSpaceName = kCGColorSpaceSRGB;
    if (useNv12) {
        // SCStream.h requires explicit colorMatrix on 420v/420f so CoreGraphics does not default
        // to ITU_R_601_4 while VideoToolbox & KuKu-GFX clients decode as BT.709.
        cfg.colorMatrix = kCGDisplayStreamYCbCrMatrix_ITU_R_709_2;
    }
    cfg.showsCursor = showCursor;
    if (kuku_macos_at_least(14) && [cfg respondsToSelector:@selector(setCaptureResolution:)]) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunguarded-availability-new"
        cfg.captureResolution = SCCaptureResolutionBest;
#pragma clang diagnostic pop
    }
    // Keep video SCStream instances strictly video-only (`capturesAudio = NO`) so frequent dynamic
    // `[SCStream updateConfiguration:]` / `[SCStream updateContentFilter:]` calls (adaptive FPS,
    // resolution scaling, input wakeups, cursor toggles, and multi-monitor switches) NEVER tear down
    // or silence ScreenCaptureKit's internal CoreAudio process tap. System audio runs on its own
    // dedicated, never-reconfigured `KukuMacDedicatedAudioCapture` stream.
    if (@available(macOS 13.0, *)) {
        cfg.capturesAudio = NO;
    }
    cfg.queueDepth = 3;
    cfg.minimumFrameInterval = CMTimeMake(1, (int32_t)(fps >= 10 ? fps : 60));
    return cfg;
}

static void kuku_vt_apply_bitrate(VTCompressionSessionRef session, uint32_t bps) {
    if (!session) return;
    uint32_t clampedBps = bps > 100000000u ? 100000000u : (bps < 100000u ? 100000u : bps);
    int32_t avgBps = (int32_t)clampedBps;
    CFNumberRef avgNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &avgBps);
    if (avgNum) {
        VTSessionSetProperty(session, kVTCompressionPropertyKey_AverageBitRate, avgNum);
        CFRelease(avgNum);
    }
    // Apple `kVTCompressionPropertyKey_DataRateLimits` takes `[bytes_per_window, window_seconds]`
    // in BYTES (never bits!): tighten to `1.08x / 0.5s` under strict user cap / `<= 25 Mbps`
    // (`fb_c7e4e6ef`), and `1.15x / 0.5s` default so sudden motion or IDR spikes never blow past
    // the requested bitrate cap.
    BOOL strictCap = (clampedBps <= 25000000u);
    BOOL ultraNarrow = (clampedBps <= 3500000u);
    // Keep high compression effort on all normal/WAN/relay streams (<= 25 Mbps);
    // switch to lowest-latency speed mode only on abundant > 25 Mbps links.
    VTSessionSetProperty(
        session,
        kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
        strictCap ? kCFBooleanFalse : kCFBooleanTrue
    );
    double periodSecs = (!strictCap || ultraNarrow) ? 0.5 : 1.0;
    double burstMult = ultraNarrow ? 1.08 : (strictCap ? 1.18 : 1.15);
    int64_t rawWindowBytes = (int64_t)llround(((double)clampedBps / 8.0) * burstMult * periodSecs);
    int64_t minWindowBytes = (clampedBps <= 3000000u) ? (32 * 1024) : (96 * 1024);
    if (rawWindowBytes < minWindowBytes) rawWindowBytes = minWindowBytes;
    if (rawWindowBytes > 48000000) rawWindowBytes = 48000000;
    int32_t burstBytes = (int32_t)rawWindowBytes;
    CFNumberRef bytesNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &burstBytes);
    CFNumberRef secsNum = CFNumberCreate(NULL, kCFNumberFloat64Type, &periodSecs);
    if (bytesNum && secsNum) {
        const void *vals[2] = { bytesNum, secsNum };
        CFArrayRef limits = CFArrayCreate(NULL, vals, 2, &kCFTypeArrayCallBacks);
        if (limits) {
            VTSessionSetProperty(session, kVTCompressionPropertyKey_DataRateLimits, limits);
            CFRelease(limits);
        }
    }
    if (bytesNum) CFRelease(bytesNum);
    if (secsNum) CFRelease(secsNum);
}

static float kuku_map_spatial_quality(
    float ratio,
    uint8_t qp_min,
    uint8_t qp_max,
    uint8_t *out_min,
    uint8_t *out_max
) {
    (void)ratio;
    uint8_t effMin = (qp_min == 0) ? 14u : (qp_min < 1u ? 1u : (qp_min > 51u ? 51u : qp_min));
    uint8_t effMax = (qp_max == 0) ? 28u : (qp_max < effMin ? effMin : (qp_max > 51u ? 51u : qp_max));
    if (out_min) *out_min = effMin;
    if (out_max) *out_max = effMax;
    if (effMax <= 24u) {
        return 0.96f;
    } else if (effMax <= 28u) {
        return 0.91f;
    } else if (effMax <= 34u) {
        return 0.80f;
    } else {
        return 0.68f;
    }
}

static void kuku_vt_apply_quality_and_qp_bounds(
    VTCompressionSessionRef session,
    float spatialQuality,
    uint8_t qpMin,
    uint8_t qpMax,
    uint32_t targetBitrateBps
) {
    if (!session) return;
    // Under strict user cap / `<= 25 Mbps`, omit `kVTCompressionPropertyKey_Quality` because
    // Apple Silicon VT lets `Quality = 0.96` override `AverageBitRate` / `DataRateLimits` (`fb_c7e4e6ef`).
    BOOL strictCap = (targetBitrateBps > 0u && targetBitrateBps <= 25000000u) || qpMax >= 40u;
    if (!strictCap) {
        float clampedQual = spatialQuality < 0.10f ? 0.10f : (spatialQuality > 1.0f ? 1.0f : spatialQuality);
        CFNumberRef qualNum = CFNumberCreate(NULL, kCFNumberFloat32Type, &clampedQual);
        if (qualNum) {
            VTSessionSetProperty(session, kVTCompressionPropertyKey_Quality, qualNum);
            CFRelease(qualNum);
        }
    }
    static CFStringRef sMinQpKey = NULL;
    static CFStringRef sMaxQpKey = NULL;
    static dispatch_once_t sQpKeysOnce;
    dispatch_once(&sQpKeysOnce, ^{
        CFStringRef const *minSym = (CFStringRef const *)dlsym(
            RTLD_DEFAULT,
            "kVTCompressionPropertyKey_MinAllowedFrameQP"
        );
        if (minSym && *minSym) {
            sMinQpKey = *minSym;
        }
        CFStringRef const *maxSym = (CFStringRef const *)dlsym(
            RTLD_DEFAULT,
            "kVTCompressionPropertyKey_MaxAllowedFrameQP"
        );
        if (maxSym && *maxSym) {
            sMaxQpKey = *maxSym;
        }
    });
    uint8_t effMin = qpMin < 1u ? 1u : (qpMin > 51u ? 51u : qpMin);
    uint8_t effMax = qpMax < effMin ? effMin : (qpMax > 51u ? 51u : qpMax);
    if (strictCap && effMax < 44u) {
        effMax = 44u;
    }
    if (sMinQpKey) {
        int32_t minVal = (int32_t)effMin;
        CFNumberRef minNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &minVal);
        if (minNum) {
            VTSessionSetProperty(session, sMinQpKey, minNum);
            CFRelease(minNum);
        }
    }
    if (sMaxQpKey) {
        int32_t maxVal = (int32_t)effMax;
        CFNumberRef maxNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &maxVal);
        if (maxNum) {
            VTSessionSetProperty(session, sMaxQpKey, maxNum);
            CFRelease(maxNum);
        }
    }
}

static void kuku_vt_output_callback(
    void *outputCallbackRefCon,
    void *sourceFrameRefCon,
    OSStatus status,
    VTEncodeInfoFlags infoFlags,
    CMSampleBufferRef sampleBuffer
) {
    @autoreleasepool {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    if (status != noErr || !sampleBuffer || !outputCallbackRefCon) {
        return;
    }
    if (!CMSampleBufferDataIsReady(sampleBuffer)) {
        return;
    }
    KukuVtCallbackBox *box = (KukuVtCallbackBox *)outputCallbackRefCon;
    os_unfair_lock_lock(&box->lock);
    if (!box->alive || !box->retainedCap) {
        os_unfair_lock_unlock(&box->lock);
        return;
    }
    KukuMacCaptureOutput *cap = (__bridge KukuMacCaptureOutput *)box->retainedCap;
    os_unfair_lock_unlock(&box->lock);
    if (!cap) {
        return;
    }

    uint8_t isKey = 1;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (attachments && CFArrayGetCount(attachments) > 0) {
        CFDictionaryRef dict = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
        if (dict && CFDictionaryContainsKey(dict, kCMSampleAttachmentKey_NotSync)) {
            CFBooleanRef notSync = (CFBooleanRef)CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync);
            if (notSync && CFBooleanGetValue(notSync)) {
                isKey = 0;
            }
        }
    }

    CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
    if (!fmt) {
        return;
    }
    CMVideoDimensions dims = CMVideoFormatDescriptionGetDimensions(fmt);
    uint32_t outW = (uint32_t)(dims.width > 0 ? dims.width : 0);
    uint32_t outH = (uint32_t)(dims.height > 0 ? dims.height : 0);

    FourCharCode subType = CMFormatDescriptionGetMediaSubType(fmt);
    uint8_t isHevc = (subType == kCMVideoCodecType_HEVC) ? 1 : 0;

    size_t paramCount = 0;
    int nalHdrLen = 4;
    OSStatus psStatus = isHevc
        ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(fmt, 0, NULL, NULL, &paramCount, &nalHdrLen)
        : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, 0, NULL, NULL, &paramCount, &nalHdrLen);
    if (isKey && (psStatus != noErr || paramCount == 0)) {
        isKey = 0;
    }
    size_t naluLenBytes = (psStatus == noErr && nalHdrLen >= 1 && nalHdrLen <= 4) ? (size_t)nalHdrLen : 4;

    CMBlockBufferRef blockBuf = CMSampleBufferGetDataBuffer(sampleBuffer);
    if (!blockBuf) {
        return;
    }
    size_t lenAtOffset = 0;
    size_t totalLen = 0;
    char *dataPtr = NULL;
    if (CMBlockBufferGetDataPointer(blockBuf, 0, &lenAtOffset, &totalLen, &dataPtr) != kCMBlockBufferNoErr || totalLen == 0) {
        return;
    }

    uint8_t *ownedAvcc = NULL;
    const uint8_t *avcc = NULL;
    if (lenAtOffset >= totalLen && dataPtr != NULL) {
        avcc = (const uint8_t *)dataPtr;
    } else {
        ownedAvcc = (uint8_t *)malloc(totalLen);
        if (!ownedAvcc) return;
        if (CMBlockBufferCopyDataBytes(blockBuf, 0, totalLen, ownedAvcc) != kCMBlockBufferNoErr) {
            free(ownedAvcc);
            return;
        }
        avcc = ownedAvcc;
    }

    size_t estCap = totalLen + 320;
    uint8_t *annexB = (uint8_t *)malloc(estCap);
    if (!annexB) {
        if (ownedAvcc) free(ownedAvcc);
        return;
    }
    size_t pos = 0;

    static const uint8_t kStartCode[4] = { 0, 0, 0, 1 };

    if (isKey && psStatus == noErr) {
        for (size_t i = 0; i < paramCount; i++) {
            const uint8_t *pPtr = NULL;
            size_t pLen = 0;
            OSStatus itemSt = isHevc
                ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(fmt, i, &pPtr, &pLen, NULL, NULL)
                : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, i, &pPtr, &pLen, NULL, NULL);
            if (itemSt == noErr && pPtr && pLen > 0) {
                if (pos + 4 + pLen > estCap) {
                    size_t nextCap = (pos + 4 + pLen) * 2;
                    uint8_t *grown = (uint8_t *)realloc(annexB, nextCap);
                    if (!grown) {
                        free(annexB);
                        if (ownedAvcc) free(ownedAvcc);
                        return;
                    }
                    annexB = grown;
                    estCap = nextCap;
                }
                memcpy(annexB + pos, kStartCode, 4);
                pos += 4;
                memcpy(annexB + pos, pPtr, pLen);
                pos += pLen;
            }
        }
    }

    size_t offset = 0;
    while (offset + naluLenBytes <= totalLen) {
        size_t naluLen = 0;
        for (size_t b = 0; b < naluLenBytes; b++) {
            naluLen = (naluLen << 8) | (size_t)avcc[offset + b];
        }
        offset += naluLenBytes;
        if (naluLen == 0 || offset + naluLen > totalLen) {
            break;
        }
        if (pos + 4 + naluLen > estCap) {
            size_t nextCap = (pos + 4 + naluLen) * 2;
            uint8_t *grown = (uint8_t *)realloc(annexB, nextCap);
            if (!grown) {
                free(annexB);
                if (ownedAvcc) free(ownedAvcc);
                return;
            }
            annexB = grown;
            estCap = nextCap;
        }
        memcpy(annexB + pos, kStartCode, 4);
        pos += 4;
        memcpy(annexB + pos, avcc + offset, naluLen);
        pos += naluLen;
        offset += naluLen;
    }

    if (ownedAvcc) {
        free(ownedAvcc);
    }
    if (pos == 0) {
        free(annexB);
        return;
    }

    [cap pushVideoAnnexB:annexB len:pos width:outW height:outH isKey:isKey isHevc:isHevc];
    }
}

static inline uint8_t kuku_clamp_u8(int32_t v) {
    if (v <= 0) return 0;
    if (v >= 255) return 255;
    return (uint8_t)v;
}

static void kuku_nv12_to_rgba(
    const uint8_t *yPlane,
    size_t yBpr,
    const uint8_t *uvPlane,
    size_t uvBpr,
    uint8_t *dstRgba,
    size_t width,
    size_t height,
    BOOL fullRange
) {
    for (size_t y = 0; y < height; y++) {
        const uint8_t *yRow = yPlane + y * yBpr;
        const uint8_t *uvRow = uvPlane + (y >> 1) * uvBpr;
        uint32_t *dst32 = (uint32_t *)(dstRgba + y * width * 4);
        for (size_t x = 0; x < width; x++) {
            int32_t yVal = (int32_t)yRow[x];
            size_t uvOff = (x & ~1u);
            int32_t d = (int32_t)uvRow[uvOff] - 128;
            int32_t e = (int32_t)uvRow[uvOff + 1] - 128;
            int32_t r, g, b;
            if (fullRange) {
                int32_t c10 = yVal << 10;
                r = (c10 + 1613 * e + 512) >> 10;
                g = (c10 - 192 * d - 479 * e + 512) >> 10;
                b = (c10 + 1900 * d + 512) >> 10;
            } else {
                // Exact Q16 BT.709 Studio-Range inverse matching `h264_vt.rs` & `h264Decoder.ts`.
                int32_t c = yVal > 16 ? (yVal - 16) : 0;
                int32_t yTerm = 76309 * c + 32768;
                r = (yTerm + 117489 * e) >> 16;
                g = (yTerm - 13975 * d - 34925 * e) >> 16;
                b = (yTerm + 138438 * d) >> 16;
            }
            dst32[x] = (uint32_t)kuku_clamp_u8(r)
                | ((uint32_t)kuku_clamp_u8(g) << 8)
                | ((uint32_t)kuku_clamp_u8(b) << 16)
                | 0xFF000000u;
        }
    }
}

static inline void kuku_bgra_to_rgba_row_u32(const uint8_t *srcRow, uint8_t *dstRow, size_t width) {
    const uint32_t *src32 = (const uint32_t *)srcRow;
    uint32_t *dst32 = (uint32_t *)dstRow;
    for (size_t x = 0; x < width; x++) {
        uint32_t px = src32[x];
        // Little-endian BGRA [B,G,R,A] -> RGBA [R,G,B,255]
        dst32[x] = ((px & 0x000000FFu) << 16)
            | (px & 0x0000FF00u)
            | ((px >> 16) & 0x000000FFu)
            | 0xFF000000u;
    }
}

static atomic_bool g_shows_cursor = false;
static _Atomic uint64_t g_last_audio_poll_ns = 0;
static _Atomic uint32_t g_audio_route_changed = 0;
static _Atomic uint64_t g_audio_tcc_denied_until_ns = 0;
#define KUKU_AUDIO_TCC_DENIED_COOLDOWN_NS (15ULL * 1000000000ULL)

static inline void kuku_audio_mark_tcc_denied_cooldown(void) {
    uint64_t untilNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + KUKU_AUDIO_TCC_DENIED_COOLDOWN_NS;
    atomic_store_explicit(&g_audio_tcc_denied_until_ns, untilNs, memory_order_release);
}

static inline BOOL kuku_audio_in_tcc_denied_cooldown(uint64_t nowNs) {
    uint64_t untilNs = atomic_load_explicit(&g_audio_tcc_denied_until_ns, memory_order_acquire);
    return untilNs != 0 && nowNs < untilNs;
}

typedef struct {
    uint32_t stage;
    int32_t code;
    uint64_t callbacks_rx;
    uint64_t frames_pushed;
    uint64_t early_drops;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t bits;
    uint32_t flags;
    uint32_t route_rebinds;
    uint32_t stall_rebinds;
    uint32_t bound_display_id;
    int32_t last_drop_status;
    uint32_t last_drop_reason;
    char domain[64];
} KukuMacAudioDiag;

enum {
    KUKU_AUDIO_DROP_NONE = 0,
    KUKU_AUDIO_DROP_NO_FORMAT = 1,
    KUKU_AUDIO_DROP_BAD_ASBD = 2,
    KUKU_AUDIO_DROP_ZERO_FRAMES = 3,
    KUKU_AUDIO_DROP_BAD_BITS = 4,
    KUKU_AUDIO_DROP_SIZE_QUERY = 5,
    KUKU_AUDIO_DROP_ALLOC = 6,
    KUKU_AUDIO_DROP_GET_ABL = 7,
    KUKU_AUDIO_DROP_ZERO_STRIDE = 8,
    KUKU_AUDIO_DROP_ZERO_TOTAL_FRAMES = 9,
    KUKU_AUDIO_DROP_INVALID_SAMPLE_BUFFER = 10,
    KUKU_AUDIO_DROP_INACTIVE_STREAM = 11,
};

enum {
    KUKU_AUDIO_DIAG_STAGE_IDLE = 0,
    KUKU_AUDIO_DIAG_STAGE_STARTING = 1,
    KUKU_AUDIO_DIAG_STAGE_STARTED = 2,
    KUKU_AUDIO_DIAG_STAGE_STREAMING = 3,
    KUKU_AUDIO_DIAG_STAGE_ERROR = 4,
    KUKU_AUDIO_DIAG_STAGE_TCC_DENIED = 5,
    KUKU_AUDIO_DIAG_STAGE_USER_STOPPED = 6,
    KUKU_AUDIO_DIAG_STAGE_ROUTE_REBIND = 7,
    KUKU_AUDIO_DIAG_STAGE_STALL_REBIND = 8,
    KUKU_AUDIO_DIAG_STAGE_PREFLIGHT_BLOCKED = 9,
    KUKU_AUDIO_DIAG_STAGE_REAPED_IDLE = 10,
};

static _Atomic uint32_t g_audio_diag_stage = KUKU_AUDIO_DIAG_STAGE_IDLE;
static _Atomic int32_t g_audio_diag_code = 0;
static _Atomic uint64_t g_audio_diag_callbacks_rx = 0;
static _Atomic uint64_t g_audio_diag_frames_pushed = 0;
static _Atomic uint64_t g_audio_diag_early_drops = 0;
static _Atomic uint32_t g_audio_diag_sample_rate = 0;
static _Atomic uint32_t g_audio_diag_channels = 0;
static _Atomic uint32_t g_audio_diag_bits = 0;
static _Atomic uint32_t g_audio_diag_flags = 0;
static _Atomic uint32_t g_audio_diag_route_rebinds = 0;
static _Atomic uint32_t g_audio_diag_stall_rebinds = 0;
static _Atomic uint32_t g_audio_diag_bound_display_id = 0;
static _Atomic int32_t g_audio_diag_last_drop_status = 0;
static _Atomic uint32_t g_audio_diag_last_drop_reason = KUKU_AUDIO_DROP_NONE;
static os_unfair_lock gAudioDiagDomainLock = OS_UNFAIR_LOCK_INIT;
static char gAudioDiagDomain[64] = {0};

static inline void kuku_audio_diag_record_drop(uint32_t reason, int32_t os_status) {
    atomic_store_explicit(&g_audio_diag_last_drop_reason, reason, memory_order_relaxed);
    if (os_status != 0) {
        atomic_store_explicit(&g_audio_diag_last_drop_status, os_status, memory_order_relaxed);
    }
    atomic_fetch_add_explicit(&g_audio_diag_early_drops, 1, memory_order_relaxed);
}

static void kuku_audio_diag_set_error(uint32_t stage, NSString * _Nullable domain, int32_t code) {
    os_unfair_lock_lock(&gAudioDiagDomainLock);
    if (domain && domain.length > 0) {
        strlcpy(gAudioDiagDomain, domain.UTF8String, sizeof(gAudioDiagDomain));
    } else {
        gAudioDiagDomain[0] = '\0';
    }
    os_unfair_lock_unlock(&gAudioDiagDomainLock);
    atomic_store_explicit(&g_audio_diag_code, code, memory_order_release);
    atomic_store_explicit(&g_audio_diag_stage, stage, memory_order_release);
}

static void kuku_audio_diag_clear_error_and_set_stage(uint32_t stage) {
    os_unfair_lock_lock(&gAudioDiagDomainLock);
    gAudioDiagDomain[0] = '\0';
    os_unfair_lock_unlock(&gAudioDiagDomainLock);
    atomic_store_explicit(&g_audio_diag_code, 0, memory_order_release);
    atomic_store_explicit(&g_audio_diag_stage, stage, memory_order_release);
}

void kuku_macos_capture_get_audio_diag(KukuMacAudioDiag *out_diag) {
    if (!out_diag) return;
    memset(out_diag, 0, sizeof(*out_diag));
    out_diag->stage = atomic_load_explicit(&g_audio_diag_stage, memory_order_acquire);
    out_diag->code = atomic_load_explicit(&g_audio_diag_code, memory_order_acquire);
    out_diag->callbacks_rx = atomic_load_explicit(&g_audio_diag_callbacks_rx, memory_order_acquire);
    out_diag->frames_pushed = atomic_load_explicit(&g_audio_diag_frames_pushed, memory_order_acquire);
    out_diag->early_drops = atomic_load_explicit(&g_audio_diag_early_drops, memory_order_acquire);
    out_diag->sample_rate = atomic_load_explicit(&g_audio_diag_sample_rate, memory_order_acquire);
    out_diag->channels = atomic_load_explicit(&g_audio_diag_channels, memory_order_acquire);
    out_diag->bits = atomic_load_explicit(&g_audio_diag_bits, memory_order_acquire);
    out_diag->flags = atomic_load_explicit(&g_audio_diag_flags, memory_order_acquire);
    out_diag->route_rebinds = atomic_load_explicit(&g_audio_diag_route_rebinds, memory_order_acquire);
    out_diag->stall_rebinds = atomic_load_explicit(&g_audio_diag_stall_rebinds, memory_order_acquire);
    out_diag->bound_display_id = atomic_load_explicit(&g_audio_diag_bound_display_id, memory_order_acquire);
    out_diag->last_drop_status = atomic_load_explicit(&g_audio_diag_last_drop_status, memory_order_acquire);
    out_diag->last_drop_reason = atomic_load_explicit(&g_audio_diag_last_drop_reason, memory_order_acquire);
    os_unfair_lock_lock(&gAudioDiagDomainLock);
    strlcpy(out_diag->domain, gAudioDiagDomain, sizeof(out_diag->domain));
    os_unfair_lock_unlock(&gAudioDiagDomainLock);
}

static BOOL kuku_is_sck_user_declined_error(NSError * _Nullable error) {
    if (!error) {
        return NO;
    }
    return error.code == -3801;
}

static void kuku_ensure_audio_route_listener(void) {
    static dispatch_once_t sAudioRouteOnce;
    dispatch_once(&sAudioRouteOnce, ^{
        AudioObjectPropertyAddress addr = {
            kAudioHardwarePropertyDefaultOutputDevice,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain
        };
        OSStatus st = AudioObjectAddPropertyListenerBlock(
            kAudioObjectSystemObject,
            &addr,
            dispatch_get_global_queue(QOS_CLASS_UTILITY, 0),
            ^(UInt32 inNumberAddresses, const AudioObjectPropertyAddress *inAddresses) {
                (void)inNumberAddresses;
                (void)inAddresses;
                atomic_store_explicit(&g_audio_route_changed, 1, memory_order_release);
            }
        );
        (void)st;
    });
}

static os_unfair_lock gAudioRingLock = OS_UNFAIR_LOCK_INIT;
static int16_t gAudioRing[KUKU_AUDIO_PCM_RING_CAP][KUKU_AUDIO_PCM_LEN];
static uint32_t gAudioRingSeq[KUKU_AUDIO_PCM_RING_CAP];
static size_t gAudioHead = 0;
static size_t gAudioCount = 0;
static uint32_t gAudioSeq = 0;

static void kuku_ensure_dedicated_audio_started_async(uint32_t hintDisplayId);
static void kuku_stop_dedicated_audio_capture(BOOL waitSync);
static void kuku_maybe_reap_idle_dedicated_audio(uint64_t nowNs);

static _Atomic uint64_t g_capture_stop_epoch = 0;
static _Atomic int g_user_stopped_capture = 0;
static _Atomic uint64_t g_user_stopped_until_ns = 0;
#define KUKU_USER_STOP_COOLDOWN_NS (3ULL * 1000000000ULL)
#define KUKU_PRIMARY_IDLE_REAP_NS (12ULL * 1000000000ULL)
void kuku_macos_capture_stop(void);

static BOOL kuku_is_sck_user_stopped_error(NSError * _Nullable error) {
    if (!error) {
        return NO;
    }
    NSString *domain = error.domain;
    NSInteger code = error.code;
    if ([domain isEqualToString:@"com.apple.ScreenCaptureKit.SCStreamErrorDomain"]
        && code == -3817) {
        return YES;
    }
    return code == -3817;
}

static void kuku_handle_user_stopped_stream(void) {
    uint64_t untilNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + KUKU_USER_STOP_COOLDOWN_NS;
    atomic_store_explicit(&g_user_stopped_until_ns, untilNs, memory_order_release);
    atomic_store_explicit(&g_user_stopped_capture, 1, memory_order_release);
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        kuku_macos_capture_stop();
    });
}

static void kuku_schedule_cached_idr(KukuMacCaptureOutput *cap, uint64_t minIdrAgeNs);
static void kuku_maybe_refresh_excluded_windows_for_cap(KukuMacCaptureOutput *cap);

@implementation KukuMacCaptureOutput

- (instancetype)init {
    self = [super init];
    if (self) {
        _lock = OS_UNFAIR_LOCK_INIT;
        pthread_mutex_init(&_vtFlushMutex, NULL);
        _vtLock = OS_UNFAIR_LOCK_INIT;
        _rgbaBuf = NULL;
        _rgbaCap = 0;
        _width = 0;
        _height = 0;
        _seq = 0;
        _active = NO;
        _streamGen = 0;
        _displayId = 0;
        _srcDisplayW = 0;
        _srcDisplayH = 0;
        _configuredOutW = 0;
        _configuredOutH = 0;
        _maxShortEdge = 0;
        _targetFps = 60;
        _streamCfgFps = 60;
        _lastStreamFpsUpdateNs = 0;
        _downwardFpsPending = NO;
        _fpsExplicitlySet = NO;
        _stream = nil;
        _activeFilter = nil;
        _legacyCgStream = NULL;
        _legacyFallbackTimer = nil;
        _excludedWindowIds = nil;
        _checkedExclusionGen = 0;
        _checkedMacos12AppGen = 0;
        _lastMacos12PidScanNs = 0;
        _macos12KnownOnScreenPids = nil;
        _exclusionBackoffUntilNs = 0;
        _exclusionFailStreak = 0;
        _lastPollNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        _rgbaSubscriberUntilNs = 0;
        _rgbaCacheH264Seq = 0;
        _filterRefreshPending = NO;
        _firstFrameSem = nil;
        _lastPixelBuf = NULL;
        dispatch_queue_attr_t serialAutoAttr = dispatch_queue_attr_make_with_autorelease_frequency(
            DISPATCH_QUEUE_SERIAL,
            DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM
        );
        dispatch_queue_attr_t hiAttr = dispatch_queue_attr_make_with_qos_class(
            serialAutoAttr,
            QOS_CLASS_USER_INTERACTIVE,
            0
        );
        _lifecycleQueue = dispatch_queue_create("com.kukuvm.remote.sclifecycle", serialAutoAttr);
        _sampleQueue = dispatch_queue_create("com.kukuvm.remote.scstream", hiAttr);
        _encodeQueue = dispatch_queue_create("com.kukuvm.remote.vtencode", hiAttr);
        _encodeSlotLock = OS_UNFAIR_LOCK_INIT;
        _pendingEncodePb = NULL;
        _pendingEncodeForceKey = NO;
        _pendingEncodeWantHevc = NO;
        _pendingEncodeTargetFps = 60;
        _pendingEncodeDesiredBps = 24000000;
        _encodeWorkerScheduled = NO;
        _vtSession = NULL;
        _vtBox = NULL;
        _invalidated = NO;
        _vtWidth = 0;
        _vtHeight = 0;
        _vtFps = 60;
        _vtBitrateBps = 24000000;
        _desiredBitrateBps = 24000000;
        _vtSpatialQuality = 0.91f;
        _desiredSpatialQuality = 0.91f;
        _vtQpMin = 14;
        _vtQpMax = 28;
        _vtQualityApplied = NO;
        _vtStrictCapActive = YES;
        _vtAboveHighBpsSinceNs = 0;
        _desiredQpMin = 14;
        _desiredQpMax = 28;
        _vtFrameIndex = 0;
        _lastVtPtsUs = 0;
        _lastVtEncodeNs = 0;
        _preferH264 = YES;
        _preferHevc = NO;
        _vtIsHevc = NO;
        _forceKeyframe = YES;
        _awaitingKeyframe = NO;
        _idrDispatchPending = NO;
        _lastIdrIsHevc = NO;
        _lastIdrEmitNs = 0;
        _lastOverflowIdrNs = 0;
        _idleSettleLeft = 2;
        _lastCursorPt = CGPointMake(-99999.0, -99999.0);
        _lastCursorSeed = -1;
        _pendingDirtyW = 0;
        _pendingDirtyH = 0;
        _pendingDirtyAll = YES;
        memset(_pendingDirtyMask, 0, sizeof(_pendingDirtyMask));
        memset(_h264Ring, 0, sizeof(_h264Ring));
        _h264Head = 0;
        _h264Count = 0;
        _h264Seq = 0;
        _highestTakenSeq = 0;
    }
    return self;
}

- (void)clearH264RingLocked {
    for (size_t i = 0; i < KUKU_H264_RING_CAP; i++) {
        if (_h264Ring[i].data) {
            free(_h264Ring[i].data);
            _h264Ring[i].data = NULL;
            _h264Ring[i].len = 0;
        }
    }
    _h264Head = 0;
    _h264Count = 0;
    _lastIdrEmitNs = 0;
    _lastIdrIsHevc = NO;
}

- (void)pushVideoAnnexB:(uint8_t *)bytes len:(size_t)len width:(uint32_t)w height:(uint32_t)h isKey:(uint8_t)isKey isHevc:(uint8_t)isHevc {
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    BOOL triggerOverflowIdr = NO;
    os_unfair_lock_lock(&_lock);
    if (isKey) {
        // Fresh IDR supersedes stale GOPs so all viewers jump cleanly to the newest keyframe
        _awaitingKeyframe = NO;
        [self clearH264RingLocked];
        _lastIdrEmitNs = nowNs;
        _lastIdrIsHevc = (isHevc != 0);
    } else if (_awaitingKeyframe) {
        // Skip trailing P-frames while waiting for a fresh live IDR catch-up keyframe
        os_unfair_lock_unlock(&_lock);
        free(bytes);
        return;
    } else {
        uint32_t unreadLag = (_highestTakenSeq > 0 && (int32_t)(_h264Seq - _highestTakenSeq) >= 0)
            ? (uint32_t)(_h264Seq - _highestTakenSeq)
            : (uint32_t)_h264Count;
        if (unreadLag > (uint32_t)_h264Count) {
            unreadLag = (uint32_t)_h264Count;
        }
        if (unreadLag >= 20) {
            // Live catch-up cap: only when ALL active viewers fall >=20 frames (~333ms at 60fps,
            // below KUKU_H264_RING_CAP=32) behind live capture do we request a fresh IDR, with a
            // 1.5s cooldown so TCP relay bursts never enter an IDR storm or wipe KuKu-GFX tiles.
            if (_lastOverflowIdrNs == 0 || (nowNs - _lastOverflowIdrNs) >= 1500000000ULL) {
                _lastOverflowIdrNs = nowNs;
                _forceKeyframe = YES;
                _awaitingKeyframe = YES;
                triggerOverflowIdr = YES;
                os_unfair_lock_unlock(&_lock);
                free(bytes);
                if (triggerOverflowIdr) {
                    kuku_schedule_cached_idr(self, 30000000ULL);
                }
                return;
            }
        }
        if (_h264Count >= KUKU_H264_RING_CAP) {
            KukuH264Slot *oldest = &_h264Ring[_h264Head];
            if (_highestTakenSeq > 0 && (int32_t)(oldest->seq - _highestTakenSeq) > 0) {
                // Evicting an unread base slot would shatter P-frame continuity and trigger an
                // immediate gapDetected IDR loop. Preserve contiguous oldest..newest and schedule
                // a single cooldown-gated IDR catch-up instead.
                if (!_awaitingKeyframe
                    && (_lastOverflowIdrNs == 0 || (nowNs - _lastOverflowIdrNs) >= 1500000000ULL)) {
                    _lastOverflowIdrNs = nowNs;
                    _forceKeyframe = YES;
                    _awaitingKeyframe = YES;
                    triggerOverflowIdr = YES;
                }
                os_unfair_lock_unlock(&_lock);
                free(bytes);
                if (triggerOverflowIdr) {
                    kuku_schedule_cached_idr(self, 30000000ULL);
                }
                return;
            }
            // Non-destructive circular eviction of only the single oldest already-read slot so
            // concurrent viewers never destroy each other's in-flight P-frames!
            if (oldest->data) {
                free(oldest->data);
                oldest->data = NULL;
                oldest->len = 0;
            }
            _h264Head = (_h264Head + 1) % KUKU_H264_RING_CAP;
            _h264Count -= 1;
        }
    }
    _h264Seq += 1;
    if (_h264Seq == 0) {
        _h264Seq = 1;
    }
    size_t idx = (_h264Head + _h264Count) % KUKU_H264_RING_CAP;
    _h264Ring[idx].data = bytes;
    _h264Ring[idx].len = len;
    _h264Ring[idx].width = w;
    _h264Ring[idx].height = h;
    _h264Ring[idx].seq = _h264Seq;
    _h264Ring[idx].isKey = isKey;
    _h264Ring[idx].isHevc = isHevc;
    uint32_t dGridCols = (w + 63u) / 64u;
    uint32_t dGridRows = (h + 63u) / 64u;
    uint32_t dRowBytes = (dGridCols + 7u) / 8u;
    size_t dMaskLen = (size_t)dRowBytes * (size_t)dGridRows;
    if (isKey != 0 || _pendingDirtyAll || _pendingDirtyW != w || _pendingDirtyH != h
        || dGridCols == 0 || dGridCols > 255u || dGridRows == 0 || dGridRows > 255u
        || dMaskLen > KUKU_MAX_DIRTY_MASK_BYTES) {
        _h264Ring[idx].dirtyGridCols = 0;
        _h264Ring[idx].dirtyMaskLen = 0;
    } else {
        _h264Ring[idx].dirtyGridCols = (uint8_t)dGridCols;
        _h264Ring[idx].dirtyMaskLen = (uint16_t)dMaskLen;
        memcpy(_h264Ring[idx].dirtyMask, _pendingDirtyMask, dMaskLen);
    }
    _pendingDirtyW = w;
    _pendingDirtyH = h;
    _pendingDirtyAll = NO;
    memset(_pendingDirtyMask, 0, sizeof(_pendingDirtyMask));
    _h264Count += 1;
    os_unfair_lock_unlock(&_lock);
}

- (void)teardownVtSessionWithPermanentInvalidation:(BOOL)permanent {
    pthread_mutex_lock(&_vtFlushMutex);
    os_unfair_lock_lock(&_vtLock);
    if (permanent) {
        _invalidated = YES;
    }
    VTCompressionSessionRef old = _vtSession;
    KukuVtCallbackBox *oldBox = _vtBox;
    _vtSession = NULL;
    _vtBox = NULL;
    _vtWidth = 0;
    _vtHeight = 0;
    _vtFrameIndex = 0;
    _lastVtPtsUs = 0;
    _lastVtEncodeNs = 0;
    if (oldBox) {
        os_unfair_lock_lock(&oldBox->lock);
        oldBox->alive = NO;
        os_unfair_lock_unlock(&oldBox->lock);
    }
    os_unfair_lock_unlock(&_vtLock);
    if (old) {
        VTCompressionSessionCompleteFrames(old, kCMTimeInvalid);
        VTCompressionSessionInvalidate(old);
        CFRelease(old);
    }
    if (oldBox) {
        CFTypeRef relCap = oldBox->retainedCap;
        oldBox->retainedCap = NULL;
        if (relCap) {
            CFRelease(relCap);
        }
        free(oldBox);
    }
    pthread_mutex_unlock(&_vtFlushMutex);
}

- (void)teardownVtSession {
    [self teardownVtSessionWithPermanentInvalidation:NO];
}

// Caller MUST hold `_vtFlushMutex` and `_vtLock`. Temporarily unlocks `_vtLock` around
// `VTCompressionSessionInvalidate` / `VTCompressionSessionCreate` / `PrepareToEncodeFrames`
// so callbacks never deadlock against `_vtLock`.
- (BOOL)ensureVtSessionLockedForWidth:(uint32_t)w height:(uint32_t)h fps:(uint32_t)fps bitrate:(uint32_t)bps preferHevc:(BOOL)preferHevc {
    if (_invalidated) {
        return NO;
    }
    uint32_t evenW = (w & ~1u);
    uint32_t evenH = (h & ~1u);
    if (evenW < 16) evenW = 16;
    if (evenH < 16) evenH = 16;
    if (fps < 8) fps = 8;
    if (fps > 144) fps = 144;
    if (bps < 400000) bps = 400000;
    if (bps > 100000000u) bps = 100000000u;
    float wantQual = _desiredSpatialQuality;
    uint8_t wantQpMin = _desiredQpMin;
    uint8_t wantQpMax = _desiredQpMax;

    // Hysteresis deadband prevents VT session destroy/recreate churn around 25 Mbps:
    // enter strict cap at <= 23.5 Mbps (or qp_max >= 40), exit only after >= 30 Mbps sustained >= 5s.
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    if (wantQpMax >= 40u || (bps > 0u && bps <= 23500000u)) {
        _vtStrictCapActive = YES;
        _vtAboveHighBpsSinceNs = 0;
    } else if (bps >= 30000000u) {
        if (_vtStrictCapActive) {
            if (_vtAboveHighBpsSinceNs == 0) {
                _vtAboveHighBpsSinceNs = nowNs;
            } else if ((nowNs - _vtAboveHighBpsSinceNs) >= 5000000000ULL) {
                _vtStrictCapActive = NO;
                _vtAboveHighBpsSinceNs = 0;
            }
        }
    } else {
        _vtAboveHighBpsSinceNs = 0;
    }
    BOOL wantStrictCap = _vtStrictCapActive;
    uint8_t effWantMin = wantQpMin < 1u ? 1u : (wantQpMin > 51u ? 51u : wantQpMin);
    uint8_t effWantMax = wantQpMax < effWantMin ? effWantMin : (wantQpMax > 51u ? 51u : wantQpMax);
    if (wantStrictCap && effWantMax < 44u) {
        effWantMax = 44u;
    }
    if (_vtSession && _vtWidth == evenW && _vtHeight == evenH && _vtIsHevc == preferHevc
        && !(_vtQualityApplied && wantStrictCap)) {
        int64_t diff = (int64_t)bps - (int64_t)_vtBitrateBps;
        if (diff < 0) diff = -diff;
        if (diff >= 24000) {
            _vtBitrateBps = bps;
            kuku_vt_apply_bitrate(_vtSession, bps);
        }
        if (fabsf(wantQual - _vtSpatialQuality) >= 0.03f
            || abs((int)effWantMax - (int)_vtQpMax) >= 2
            || abs((int)effWantMin - (int)_vtQpMin) >= 2) {
            _vtSpatialQuality = wantQual;
            _vtQpMin = effWantMin;
            _vtQpMax = effWantMax;
            if (!wantStrictCap) {
                _vtQualityApplied = YES;
            }
            kuku_vt_apply_quality_and_qp_bounds(_vtSession, wantQual, effWantMin, effWantMax, bps);
        }
        if (fps != _vtFps) {
            _vtFps = fps;
            int32_t expFps = (int32_t)fps;
            CFNumberRef fpsNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &expFps);
            if (fpsNum) {
                VTSessionSetProperty(_vtSession, kVTCompressionPropertyKey_ExpectedFrameRate, fpsNum);
                CFRelease(fpsNum);
            }
        }
        return YES;
    }

    VTCompressionSessionRef old = _vtSession;
    KukuVtCallbackBox *oldBox = _vtBox;
    _vtSession = NULL;
    _vtBox = NULL;
    _vtWidth = 0;
    _vtHeight = 0;
    if (oldBox) {
        os_unfair_lock_lock(&oldBox->lock);
        oldBox->alive = NO;
        os_unfair_lock_unlock(&oldBox->lock);
    }
    os_unfair_lock_unlock(&_vtLock);

    if (old) {
        VTCompressionSessionCompleteFrames(old, kCMTimeInvalid);
        VTCompressionSessionInvalidate(old);
        CFRelease(old);
    }
    if (oldBox) {
        CFTypeRef relCap = oldBox->retainedCap;
        oldBox->retainedCap = NULL;
        if (relCap) {
            CFRelease(relCap);
        }
        free(oldBox);
    }

    KukuVtCallbackBox *box = (KukuVtCallbackBox *)calloc(1, sizeof(KukuVtCallbackBox));
    if (!box) {
        os_unfair_lock_lock(&_vtLock);
        return NO;
    }
    box->lock = OS_UNFAIR_LOCK_INIT;
    box->alive = YES;
    box->retainedCap = CFBridgingRetain(self);

    VTCompressionSessionRef session = NULL;
    BOOL actualHevc = NO;
    if (preferHevc) {
        OSStatus hevcSt = VTCompressionSessionCreate(
            NULL,
            (int32_t)evenW,
            (int32_t)evenH,
            kCMVideoCodecType_HEVC,
            NULL,
            NULL,
            NULL,
            kuku_vt_output_callback,
            box,
            &session
        );
        if (hevcSt == noErr && session != NULL) {
            actualHevc = YES;
        } else {
            session = NULL;
        }
    }
    if (!session) {
        OSStatus st = VTCompressionSessionCreate(
            NULL,
            (int32_t)evenW,
            (int32_t)evenH,
            kCMVideoCodecType_H264,
            NULL,
            NULL,
            NULL,
            kuku_vt_output_callback,
            box,
            &session
        );
        if (st != noErr || !session) {
            os_unfair_lock_lock(&box->lock);
            box->alive = NO;
            os_unfair_lock_unlock(&box->lock);
            CFTypeRef relCap = box->retainedCap;
            box->retainedCap = NULL;
            if (relCap) {
                CFRelease(relCap);
            }
            free(box);
            os_unfair_lock_lock(&_vtLock);
            return NO;
        }
    }

    VTSessionSetProperty(session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
    // Strict zero B-frames (`AllowFrameReordering = NO`) + closed-GOP IDRs (`AllowOpenGOP = NO`)
    // + zero lookahead (`MaxFrameDelayCount = 0`) + full spatial sub-pel quality for Retina text
    // + explicit ITU-R BT.709 color primaries / transfer / YCbCr matrix so Display P3 / sRGB colors
    // never wash out on Windows or Android controllers.
    VTSessionSetProperty(session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
    VTSessionSetProperty(session, kVTCompressionPropertyKey_AllowOpenGOP, kCFBooleanFalse);
    VTSessionSetProperty(session, kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, kCFBooleanFalse);
    VTSessionSetProperty(session, kVTCompressionPropertyKey_ColorPrimaries, kCMFormatDescriptionColorPrimaries_ITU_R_709_2);
    // Tag IEC 61966-2-1 sRGB transfer so WebKit/Chromium do not apply BT.709/BT.1886 dark-toe
    // gamma crush on dark UIs relative to lossless sRGB `kuku-tile` patches.
    if (VTSessionSetProperty(session, kVTCompressionPropertyKey_TransferFunction, kCMFormatDescriptionTransferFunction_sRGB) != noErr) {
        VTSessionSetProperty(session, kVTCompressionPropertyKey_TransferFunction, kCMFormatDescriptionTransferFunction_ITU_R_709_2);
    }
    VTSessionSetProperty(session, kVTCompressionPropertyKey_YCbCrMatrix, kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2);
    int32_t zeroFrameDelay = 0;
    CFNumberRef delayNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &zeroFrameDelay);
    if (delayNum) {
        VTSessionSetProperty(session, kVTCompressionPropertyKey_MaxFrameDelayCount, delayNum);
        CFRelease(delayNum);
    }
    if (actualHevc) {
        VTSessionSetProperty(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main_AutoLevel);
    } else {
        // High AutoLevel (CABAC + 8x8 DCT transform) with strict `AllowFrameReordering = NO` &
        // `MaxFrameDelayCount = 0` (zero B-frames, zero reorder hold) yields ~30% sharper Retina
        // UI text at equal bitrate, falling back cleanly to Main -> ConstrainedBaseline -> Baseline.
        if (VTSessionSetProperty(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel) != noErr) {
            if (VTSessionSetProperty(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Main_AutoLevel) != noErr) {
                if (VTSessionSetProperty(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel) != noErr) {
                    VTSessionSetProperty(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Baseline_AutoLevel);
                }
            }
        }
    }

    int32_t expFps = (int32_t)fps;
    CFNumberRef fpsNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &expFps);
    if (fpsNum) {
        VTSessionSetProperty(session, kVTCompressionPropertyKey_ExpectedFrameRate, fpsNum);
        CFRelease(fpsNum);
    }
    // 60s GOP eliminates periodic IDR spikes on 3M–5M relays; instant recovery uses PLI/FIR ForceKeyFrame!
    int32_t gop = (int32_t)(fps * 60);
    if (gop < 300) gop = 300;
    if (gop > 3600) gop = 3600;
    CFNumberRef gopNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &gop);
    if (gopNum) {
        VTSessionSetProperty(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, gopNum);
        CFRelease(gopNum);
    }
    kuku_vt_apply_quality_and_qp_bounds(session, wantQual, wantQpMin, wantQpMax, bps);
    kuku_vt_apply_bitrate(session, bps);

    if (VTCompressionSessionPrepareToEncodeFrames(session) != noErr) {
        os_unfair_lock_lock(&box->lock);
        box->alive = NO;
        os_unfair_lock_unlock(&box->lock);
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
        CFTypeRef relCap = box->retainedCap;
        box->retainedCap = NULL;
        if (relCap) {
            CFRelease(relCap);
        }
        free(box);
        os_unfair_lock_lock(&_vtLock);
        return NO;
    }

    os_unfair_lock_lock(&_vtLock);
    if (_invalidated) {
        os_unfair_lock_unlock(&_vtLock);
        os_unfair_lock_lock(&box->lock);
        box->alive = NO;
        os_unfair_lock_unlock(&box->lock);
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
        CFTypeRef relCap = box->retainedCap;
        box->retainedCap = NULL;
        if (relCap) {
            CFRelease(relCap);
        }
        free(box);
        os_unfair_lock_lock(&_vtLock);
        return NO;
    }

    _vtSession = session;
    _vtBox = box;
    _vtWidth = evenW;
    _vtHeight = evenH;
    _vtFps = fps;
    _vtBitrateBps = bps;
    _vtSpatialQuality = wantQual;
    _vtQpMin = effWantMin;
    _vtQpMax = effWantMax;
    _vtQualityApplied = !wantStrictCap;
    _vtIsHevc = actualHevc;
    _vtFrameIndex = 0;
    return YES;
}

- (BOOL)encodePixelBuffer:(CVPixelBufferRef)imageBuf
                 forceKey:(BOOL)forceKey
                 wantHevc:(BOOL)wantHevc
                targetFps:(uint32_t)targetFps
               desiredBps:(uint32_t)desiredBps {
    if (!imageBuf) {
        return NO;
    }
    size_t w = CVPixelBufferGetWidth(imageBuf);
    size_t h = CVPixelBufferGetHeight(imageBuf);
    if (w == 0 || h == 0) {
        return NO;
    }
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    uint32_t effCapFps = targetFps >= 10 ? targetFps : 60;
    uint64_t minIntervalNs = 1000000000ULL / (uint64_t)(effCapFps + 2);

    BOOL encoded = NO;
    VTCompressionSessionRef sessionToFlush = NULL;
    pthread_mutex_lock(&_vtFlushMutex);
    os_unfair_lock_lock(&_vtLock);
    if (!_invalidated) {
        BOOL paceSkip = (!forceKey && _vtFrameIndex > 0 && _lastVtEncodeNs > 0 && (nowNs - _lastVtEncodeNs) < minIntervalNs);
        if (paceSkip) {
            encoded = YES;
        } else if ([self ensureVtSessionLockedForWidth:(uint32_t)w height:(uint32_t)h fps:effCapFps bitrate:desiredBps preferHevc:wantHevc]) {
            _lastVtEncodeNs = nowNs;
            int64_t nowUs = (int64_t)(nowNs / 1000ULL);
            if (nowUs <= _lastVtPtsUs) {
                nowUs = _lastVtPtsUs + 1000;
            }
            _lastVtPtsUs = nowUs;
            // Strictly monotonic microsecond PTS (`timescale = 1,000,000`) guarantees PTS NEVER jumps
            // backwards when `_vtFps` changes dynamically (`still_fps` <-> `120fps`) or when static-screen
            // synthetic IDR keyframes are injected between `SCStream` callbacks.
            CMTime pts = CMTimeMake(nowUs, 1000000);
            CMTime dur = CMTimeMake(1, (int32_t)_vtFps);
            _vtFrameIndex += 1;
            CFDictionaryRef frameProps = NULL;
            if (forceKey || _vtFrameIndex == 1) {
                const void *keys[1] = { kVTEncodeFrameOptionKey_ForceKeyFrame };
                const void *vals[1] = { kCFBooleanTrue };
                frameProps = CFDictionaryCreate(
                    NULL, keys, vals, 1,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks
                );
            }
            VTEncodeInfoFlags infoFlags = 0;
            OSStatus encSt = VTCompressionSessionEncodeFrame(
                _vtSession,
                imageBuf,
                pts,
                dur,
                frameProps,
                NULL,
                &infoFlags
            );
            if (frameProps) {
                CFRelease(frameProps);
            }
            if (encSt == noErr && _vtSession) {
                encoded = YES;
                sessionToFlush = (VTCompressionSessionRef)CFRetain(_vtSession);
            }
        }
    }
    os_unfair_lock_unlock(&_vtLock);

    if (sessionToFlush) {
        // Immediately flush the encoded frame out of Apple Silicon Media Engine so single
        // post-keystroke / post-click / static-reconnect frames NEVER wait inside VideoToolbox!
        // Held under `_vtFlushMutex` so `VTCompressionSessionInvalidate` cannot race with `CompleteFrames`.
        VTCompressionSessionCompleteFrames(sessionToFlush, kCMTimeInvalid);
        CFRelease(sessionToFlush);
    }
    pthread_mutex_unlock(&_vtFlushMutex);
    return encoded;
}

- (void)enqueueEncodePixelBuffer:(CVPixelBufferRef)imageBuf
                        forceKey:(BOOL)forceKey
                        wantHevc:(BOOL)wantHevc
                       targetFps:(uint32_t)targetFps
                      desiredBps:(uint32_t)desiredBps {
    if (!imageBuf || !_encodeQueue) {
        return;
    }
    CVPixelBufferRetain(imageBuf);
    CVPixelBufferRef replaced = NULL;
    BOOL shouldSchedule = NO;
    os_unfair_lock_lock(&_encodeSlotLock);
    replaced = _pendingEncodePb;
    _pendingEncodePb = imageBuf;
    if (replaced != NULL) {
        _pendingEncodeForceKey = _pendingEncodeForceKey || forceKey;
    } else {
        _pendingEncodeForceKey = forceKey;
    }
    _pendingEncodeWantHevc = wantHevc;
    _pendingEncodeTargetFps = targetFps;
    _pendingEncodeDesiredBps = desiredBps;
    if (!_encodeWorkerScheduled) {
        _encodeWorkerScheduled = YES;
        shouldSchedule = YES;
    }
    os_unfair_lock_unlock(&_encodeSlotLock);
    if (replaced) {
        CVPixelBufferRelease(replaced);
    }
    if (!shouldSchedule) {
        return;
    }
    dispatch_async(_encodeQueue, ^{
        for (;;) {
            os_unfair_lock_lock(&_encodeSlotLock);
            CVPixelBufferRef pb = _pendingEncodePb;
            if (!pb) {
                _encodeWorkerScheduled = NO;
                os_unfair_lock_unlock(&_encodeSlotLock);
                break;
            }
            _pendingEncodePb = NULL;
            BOOL fk = _pendingEncodeForceKey;
            BOOL wh = _pendingEncodeWantHevc;
            uint32_t tf = _pendingEncodeTargetFps;
            uint32_t db = _pendingEncodeDesiredBps;
            _pendingEncodeForceKey = NO;
            os_unfair_lock_unlock(&_encodeSlotLock);

            [self encodePixelBuffer:pb forceKey:fk wantHevc:wh targetFps:tf desiredBps:db];
            CVPixelBufferRelease(pb);

            dispatch_semaphore_t sigSem = nil;
            os_unfair_lock_lock(&_lock);
            if (_firstFrameSem != nil && (_h264Count > 0 || _seq > 0)) {
                sigSem = _firstFrameSem;
                _firstFrameSem = nil;
            }
            os_unfair_lock_unlock(&_lock);
            if (sigSem) {
                dispatch_semaphore_signal(sigSem);
            }
        }
    });
}

- (void)copyPixelBufferToRgbaCache:(CVPixelBufferRef)imageBuf {
    if (!imageBuf) {
        return;
    }
    size_t w = CVPixelBufferGetWidth(imageBuf);
    size_t h = CVPixelBufferGetHeight(imageBuf);
    if (w == 0 || h == 0) {
        return;
    }
    OSType pxFmt = CVPixelBufferGetPixelFormatType(imageBuf);
    BOOL isNv12 = (pxFmt == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        || pxFmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
    if (CVPixelBufferLockBaseAddress(imageBuf, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess) {
        size_t needed = w * h * 4;
        if (isNv12) {
            if (CVPixelBufferGetPlaneCount(imageBuf) >= 2) {
                const uint8_t *yPlane = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(imageBuf, 0);
                size_t yBpr = CVPixelBufferGetBytesPerRowOfPlane(imageBuf, 0);
                const uint8_t *uvPlane = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(imageBuf, 1);
                size_t uvBpr = CVPixelBufferGetBytesPerRowOfPlane(imageBuf, 1);
                size_t minUvBpr = (w + 1u) & ~1u;
                if (yPlane != NULL && uvPlane != NULL && yBpr >= w && uvBpr >= minUvBpr) {
                    BOOL fullRange = (pxFmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
                    os_unfair_lock_lock(&_lock);
                    if (_rgbaCap < needed) {
                        uint8_t *nextBuf = (uint8_t *)realloc(_rgbaBuf, needed);
                        if (nextBuf) {
                            _rgbaBuf = nextBuf;
                            _rgbaCap = needed;
                        }
                    }
                    if (_rgbaBuf && _rgbaCap >= needed) {
                        kuku_nv12_to_rgba(yPlane, yBpr, uvPlane, uvBpr, _rgbaBuf, w, h, fullRange);
                        _width = (uint32_t)w;
                        _height = (uint32_t)h;
                        _seq += 1;
                        if (_seq == 0) {
                            _seq = 1;
                        }
                        _rgbaCacheH264Seq = _h264Seq;
                    }
                    os_unfair_lock_unlock(&_lock);
                }
            }
        } else {
            size_t bpr = CVPixelBufferGetBytesPerRow(imageBuf);
            const uint8_t *base = (const uint8_t *)CVPixelBufferGetBaseAddress(imageBuf);
            if (base != NULL && bpr >= w * 4) {
                os_unfair_lock_lock(&_lock);
                if (_rgbaCap < needed) {
                    uint8_t *nextBuf = (uint8_t *)realloc(_rgbaBuf, needed);
                    if (nextBuf) {
                        _rgbaBuf = nextBuf;
                        _rgbaCap = needed;
                    }
                }
                if (_rgbaBuf && _rgbaCap >= needed) {
                    for (size_t y = 0; y < h; y++) {
                        kuku_bgra_to_rgba_row_u32(base + y * bpr, _rgbaBuf + y * w * 4, w);
                    }
                    _width = (uint32_t)w;
                    _height = (uint32_t)h;
                    _seq += 1;
                    if (_seq == 0) {
                        _seq = 1;
                    }
                    _rgbaCacheH264Seq = _h264Seq;
                }
                os_unfair_lock_unlock(&_lock);
            }
        }
        CVPixelBufferUnlockBaseAddress(imageBuf, kCVPixelBufferLock_ReadOnly);
    }
}

- (void)dealloc {
    os_unfair_lock_lock(&_encodeSlotLock);
    CVPixelBufferRef pendingPb = _pendingEncodePb;
    _pendingEncodePb = NULL;
    os_unfair_lock_unlock(&_encodeSlotLock);
    if (pendingPb) {
        CVPixelBufferRelease(pendingPb);
    }
    [self teardownVtSessionWithPermanentInvalidation:YES];
    os_unfair_lock_lock(&_lock);
    CVPixelBufferRef oldPb = _lastPixelBuf;
    _lastPixelBuf = NULL;
    _excludedWindowIds = nil;
    _macos12KnownOnScreenPids = nil;
    [self clearH264RingLocked];
    if (_rgbaBuf) {
        free(_rgbaBuf);
        _rgbaBuf = NULL;
        _rgbaCap = 0;
    }
    os_unfair_lock_unlock(&_lock);
    if (oldPb) {
        CVPixelBufferRelease(oldPb);
    }
    pthread_mutex_destroy(&_vtFlushMutex);
}

static inline void kuku_mark_dirty_px_rect(
    uint8_t *mask,
    uint32_t w,
    uint32_t h,
    double rx,
    double ry,
    double rw,
    double rh
) {
    if (!mask || w == 0 || h == 0 || rw <= 0.0 || rh <= 0.0) {
        return;
    }
    double x0 = floor(rx - 4.0);
    double y0 = floor(ry - 4.0);
    double x1 = ceil(rx + rw + 4.0) - 1.0;
    double y1 = ceil(ry + rh + 4.0) - 1.0;
    if (x1 < 0.0 || y1 < 0.0 || x0 >= (double)w || y0 >= (double)h) {
        return;
    }
    if (x0 < 0.0) x0 = 0.0;
    if (y0 < 0.0) y0 = 0.0;
    if (x1 >= (double)w) x1 = (double)(w - 1);
    if (y1 >= (double)h) y1 = (double)(h - 1);
    uint32_t gridCols = (w + 63u) / 64u;
    uint32_t rowBytes = (gridCols + 7u) / 8u;
    uint32_t gx0 = (uint32_t)x0 >> 6;
    uint32_t gx1 = (uint32_t)x1 >> 6;
    uint32_t gy0 = (uint32_t)y0 >> 6;
    uint32_t gy1 = (uint32_t)y1 >> 6;
    for (uint32_t gy = gy0; gy <= gy1; gy++) {
        uint8_t *row = mask + (size_t)gy * (size_t)rowBytes;
        for (uint32_t gx = gx0; gx <= gx1; gx++) {
            row[gx >> 3] |= (uint8_t)(1u << (gx & 7u));
        }
    }
}

static inline BOOL kuku_extract_cgrect(id elem, CGRect *outRect) {
    if (!elem || !outRect) {
        return NO;
    }
    if ([elem isKindOfClass:[NSDictionary class]]) {
        return CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)elem, outRect) ? YES : NO;
    }
    if ([elem isKindOfClass:[NSValue class]]) {
        NSValue *val = (NSValue *)elem;
        if (strcmp(val.objCType, @encode(CGRect)) == 0) {
            [val getValue:outRect];
            return YES;
        }
    }
    return NO;
}

- (void)ingestScreenSampleBuffer:(CMSampleBufferRef)sampleBuffer fromStream:(SCStream *)stream {
    if (!sampleBuffer || !CMSampleBufferIsValid(sampleBuffer)) {
        return;
    }

    // Zero-Bandwidth Static Screen Skip (dirty-region inspection):
    // When ScreenCaptureKit reports `SCFrameStatusIdle` or empty `SCStreamFrameInfoDirtyRects`,
    // emit at most 1 trailing settle P-frame and then drop to TRUE 0 KB/s network & 0% encoder load!
    BOOL hasDirtyPixels = YES;
    NSArray *frameDirtyRects = nil;
    double frameContentScale = 1.0;
    CFArrayRef sampleAttachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (sampleAttachments && CFArrayGetCount(sampleAttachments) > 0) {
        NSDictionary *att = (__bridge NSDictionary *)CFArrayGetValueAtIndex(sampleAttachments, 0);
        if ([att isKindOfClass:[NSDictionary class]]) {
            NSNumber *statusNum = att[SCStreamFrameInfoStatus];
            if (statusNum != nil && [statusNum integerValue] != SCFrameStatusComplete) {
                hasDirtyPixels = NO;
            } else {
                NSArray *dirtyRects = att[SCStreamFrameInfoDirtyRects];
                if ([dirtyRects isKindOfClass:[NSArray class]]) {
                    frameDirtyRects = dirtyRects;
                    if (dirtyRects.count == 0) {
                        hasDirtyPixels = NO;
                    }
                }
            }
            NSNumber *csNum = att[SCStreamFrameInfoContentScale];
            if ([csNum isKindOfClass:[NSNumber class]]) {
                double cs = [csNum doubleValue];
                if (cs > 0.05 && cs <= 8.0) {
                    frameContentScale = cs;
                }
            }
        }
    }

    CVImageBufferRef imageBuf = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!imageBuf) {
        // `SCFrameStatusIdle` delivers `imageBuf == NULL` when the desktop has 0 dirty pixels.
        // If a viewer requested an IDR keyframe while the screen is static, immediately re-encode
        // our retained `_lastPixelBuf` so no viewer ever stalls waiting for screen motion!
        CVPixelBufferRef idleCachedPb = NULL;
        BOOL idleWantH264 = NO;
        BOOL idleWantHevc = NO;
        uint32_t idleBps = 24000000;
        uint32_t idleFps = 60;
        os_unfair_lock_lock(&_lock);
        if (_active && (stream == nil || stream == _stream) && _forceKeyframe && _preferH264 && _lastPixelBuf != NULL) {
            _forceKeyframe = NO;
            idleCachedPb = CVPixelBufferRetain(_lastPixelBuf);
            idleWantH264 = YES;
            idleWantHevc = _preferHevc;
            idleBps = _desiredBitrateBps;
            idleFps = _targetFps;
        }
        os_unfair_lock_unlock(&_lock);
        if (idleCachedPb) {
            if (idleWantH264) {
                [self encodePixelBuffer:idleCachedPb forceKey:YES wantHevc:idleWantHevc targetFps:idleFps desiredBps:idleBps];
            }
            CVPixelBufferRelease(idleCachedPb);
        }
        return;
    }
    size_t w = CVPixelBufferGetWidth(imageBuf);
    size_t h = CVPixelBufferGetHeight(imageBuf);
    if (w == 0 || h == 0) {
        return;
    }

    BOOL showCursorActive = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
    CGPoint curCursorPt = CGPointZero;
    int curCursorSeed = 0;
    CGRect prelockedDispBounds = CGRectZero;
    if (showCursorActive) {
        CGEventRef posEv = CGEventCreate(NULL);
        if (posEv != NULL) {
            curCursorPt = CGEventGetLocation(posEv);
            CFRelease(posEv);
        }
        curCursorSeed = (CGSCurrentCursorSeed != NULL) ? CGSCurrentCursorSeed() : 0;
        prelockedDispBounds = (_displayId != 0) ? CGDisplayBounds(_displayId) : CGDisplayBounds(CGMainDisplayID());
    }

    os_unfair_lock_lock(&_lock);
    if (!_active || (stream != nil && stream != _stream)) {
        os_unfair_lock_unlock(&_lock);
        return;
    }
    BOOL cursorMovedOrChanged = NO;
    CGPoint prevCursorPt = _lastCursorPt;
    if (showCursorActive) {
        if (fabs(curCursorPt.x - _lastCursorPt.x) >= 0.5
            || fabs(curCursorPt.y - _lastCursorPt.y) >= 0.5
            || curCursorSeed != _lastCursorSeed) {
            _lastCursorPt = curCursorPt;
            _lastCursorSeed = curCursorSeed;
            hasDirtyPixels = YES;
            cursorMovedOrChanged = YES;
        }
    }
    uint32_t dGridCols = ((uint32_t)w + 63u) / 64u;
    uint32_t dGridRows = ((uint32_t)h + 63u) / 64u;
    uint32_t dRowBytes = (dGridCols + 7u) / 8u;
    size_t dMaskLen = (size_t)dRowBytes * (size_t)dGridRows;
    if (dGridCols == 0 || dGridCols > 255u || dGridRows == 0 || dGridRows > 255u
        || dMaskLen > KUKU_MAX_DIRTY_MASK_BYTES
        || _pendingDirtyW != (uint32_t)w || _pendingDirtyH != (uint32_t)h) {
        _pendingDirtyW = (uint32_t)w;
        _pendingDirtyH = (uint32_t)h;
        _pendingDirtyAll = YES;
        memset(_pendingDirtyMask, 0, sizeof(_pendingDirtyMask));
    } else if (!_pendingDirtyAll) {
        if (frameDirtyRects == nil) {
            _pendingDirtyAll = YES;
        } else {
            for (id elem in frameDirtyRects) {
                CGRect r = CGRectZero;
                if (!kuku_extract_cgrect(elem, &r)) {
                    _pendingDirtyAll = YES;
                    break;
                }
                if (!CGRectIsEmpty(r) && !CGRectIsNull(r)) {
                    kuku_mark_dirty_px_rect(_pendingDirtyMask, (uint32_t)w, (uint32_t)h, r.origin.x, r.origin.y, r.size.width, r.size.height);
                    if (fabs(frameContentScale - 1.0) > 0.01) {
                        kuku_mark_dirty_px_rect(
                            _pendingDirtyMask,
                            (uint32_t)w,
                            (uint32_t)h,
                            r.origin.x * frameContentScale,
                            r.origin.y * frameContentScale,
                            r.size.width * frameContentScale,
                            r.size.height * frameContentScale
                        );
                    }
                }
            }
            if (!_pendingDirtyAll && showCursorActive && cursorMovedOrChanged) {
                CGRect dispBounds = prelockedDispBounds;
                if (dispBounds.size.width > 0.0 && dispBounds.size.height > 0.0) {
                    double sx = (double)w / dispBounds.size.width;
                    double sy = (double)h / dispBounds.size.height;
                    if (prevCursorPt.x > -90000.0 && prevCursorPt.y > -90000.0) {
                        double px = (prevCursorPt.x - dispBounds.origin.x) * sx;
                        double py = (prevCursorPt.y - dispBounds.origin.y) * sy;
                        kuku_mark_dirty_px_rect(_pendingDirtyMask, (uint32_t)w, (uint32_t)h, px - 24.0, py - 24.0, 72.0, 72.0);
                    }
                    double cx = (curCursorPt.x - dispBounds.origin.x) * sx;
                    double cy = (curCursorPt.y - dispBounds.origin.y) * sy;
                    kuku_mark_dirty_px_rect(_pendingDirtyMask, (uint32_t)w, (uint32_t)h, cx - 24.0, cy - 24.0, 72.0, 72.0);
                } else {
                    _pendingDirtyAll = YES;
                }
            }
        }
    }
    CVPixelBufferRef prevPb = _lastPixelBuf;
    _lastPixelBuf = CVPixelBufferRetain(imageBuf);
    BOOL wantH264 = _preferH264;
    BOOL wantHevc = _preferHevc;
    BOOL forceKey = _forceKeyframe || (_h264Count == 0 && wantH264);
    BOOL haveRgbaYet = (_seq > 0);
    BOOL haveInitialFrame = haveRgbaYet || (wantH264 && _h264Seq > 0);
    if (!hasDirtyPixels && !forceKey && haveInitialFrame) {
        if (_idleSettleLeft == 0) {
            os_unfair_lock_unlock(&_lock);
            if (prevPb) {
                CVPixelBufferRelease(prevPb);
            }
            return;
        }
        _idleSettleLeft -= 1;
    } else if (hasDirtyPixels) {
        _idleSettleLeft = cursorMovedOrChanged ? 3 : (_idleSettleLeft > 2 ? _idleSettleLeft : 2);
    }
    if (forceKey) {
        _forceKeyframe = NO;
    }
    uint32_t desiredBps = _desiredBitrateBps;
    uint32_t targetFps = _targetFps;
    uint64_t rgbaSubUntilNs = _rgbaSubscriberUntilNs;
    os_unfair_lock_unlock(&_lock);
    if (prevPb) {
        CVPixelBufferRelease(prevPb);
    }

    kuku_maybe_refresh_excluded_windows_for_cap(self);

    BOOL h264Encoded = NO;
    if (wantH264) {
        [self enqueueEncodePixelBuffer:imageBuf forceKey:forceKey wantHevc:wantHevc targetFps:targetFps desiredBps:desiredBps];
        h264Encoded = YES;
    }

    // Zero-copy win: when hardware H.264/HEVC is active and no live RGBA subscriber (such as
    // `"desktop-all"` multi-monitor compositing or explicit RGBA polling) is active, skip ALL
    // CPU BGRA/NV12->RGBA readback and `_rgbaBuf` allocation!
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    BOOL needRgbaCopy = !wantH264 || !h264Encoded || (nowNs < rgbaSubUntilNs);
    if (needRgbaCopy) {
        [self copyPixelBufferToRgbaCache:imageBuf];
    }

    dispatch_semaphore_t sigSem = nil;
    os_unfair_lock_lock(&_lock);
    if (_firstFrameSem != nil && (_h264Count > 0 || _seq > 0)) {
        sigSem = _firstFrameSem;
        _firstFrameSem = nil;
    }
    os_unfair_lock_unlock(&_lock);
    if (sigSem) {
        dispatch_semaphore_signal(sigSem);
    }
}

- (void)stream:(SCStream *)stream
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
        ofType:(SCStreamOutputType)type {
    @autoreleasepool {
        if (!sampleBuffer || !CMSampleBufferIsValid(sampleBuffer)) {
            return;
        }
        if (type != SCStreamOutputTypeScreen) {
            return;
        }
        [self ingestScreenSampleBuffer:sampleBuffer fromStream:stream];
    }
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    @autoreleasepool {
        os_unfair_lock_lock(&_lock);
        // Only mark inactive if the stopped stream is STILL the current `_stream`!
        // Prevents an async teardown callback of a stopped stream from poisoning a newly restarted stream!
        if (stream != nil && stream == _stream) {
            _active = NO;
            _stream = nil;
            _activeFilter = nil;
            _legacyCgStream = NULL;
            _legacyFallbackTimer = nil;
            _excludedWindowIds = nil;
            _checkedMacos12AppGen = 0;
            _lastMacos12PidScanNs = 0;
            _macos12KnownOnScreenPids = nil;
        }
        os_unfair_lock_unlock(&_lock);
        if (kuku_is_sck_user_stopped_error(error)) {
            kuku_handle_user_stopped_stream();
        }
    }
}

- (void)ingestLegacyPixelBuffer:(CVPixelBufferRef)imageBuf {
    if (!imageBuf) {
        return;
    }
    size_t w = CVPixelBufferGetWidth(imageBuf);
    size_t h = CVPixelBufferGetHeight(imageBuf);
    if (w == 0 || h == 0) {
        return;
    }
    os_unfair_lock_lock(&_lock);
    if (!_active || (_legacyCgStream == NULL && _legacyFallbackTimer == nil)) {
        os_unfair_lock_unlock(&_lock);
        return;
    }
    CVPixelBufferRef prevPb = _lastPixelBuf;
    _lastPixelBuf = CVPixelBufferRetain(imageBuf);
    _pendingDirtyAll = YES;
    BOOL wantH264 = _preferH264;
    BOOL wantHevc = _preferHevc;
    BOOL forceKey = _forceKeyframe || (_h264Count == 0 && wantH264);
    if (forceKey) {
        _forceKeyframe = NO;
    }
    uint32_t desiredBps = _desiredBitrateBps;
    uint32_t targetFps = _targetFps;
    uint64_t rgbaSubUntilNs = _rgbaSubscriberUntilNs;
    os_unfair_lock_unlock(&_lock);
    if (prevPb) {
        CVPixelBufferRelease(prevPb);
    }

    BOOL h264Encoded = NO;
    if (wantH264) {
        [self enqueueEncodePixelBuffer:imageBuf forceKey:forceKey wantHevc:wantHevc targetFps:targetFps desiredBps:desiredBps];
        h264Encoded = YES;
    }

    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    BOOL needRgbaCopy = !wantH264 || !h264Encoded || (nowNs < rgbaSubUntilNs);
    if (needRgbaCopy) {
        [self copyPixelBufferToRgbaCache:imageBuf];
    }

    dispatch_semaphore_t sigSem = nil;
    os_unfair_lock_lock(&_lock);
    if (_firstFrameSem != nil && (_h264Count > 0 || _seq > 0)) {
        sigSem = _firstFrameSem;
        _firstFrameSem = nil;
    }
    os_unfair_lock_unlock(&_lock);
    if (sigSem) {
        dispatch_semaphore_signal(sigSem);
    }
}

@end

// ============================================================================
// Dedicated Never-Reconfigured Pre-Mute System Audio Stream (`macOS 13.0+`)
// ============================================================================
// Running `SCStreamOutputTypeAudio` on its own lightweight `SCStream` with a
// minimal 2x2 dummy `SCStreamOutputTypeScreen` sink (explicitly no-oped in
// `stream:didOutputSampleBuffer:ofType:`) and ZERO `updateConfiguration:` /
// `updateContentFilter:` calls ensures `replayd` never stalls or drops the
// remote audio queue while keeping pre-mute system audio isolated across
// resolution/HiDPI switches, adaptive FPS throttling, cursor toggles, and
// privacy curtains.

static inline uint32_t kuku_bswap32_u(uint32_t v) {
    return ((v & 0x000000FFu) << 24)
        | ((v & 0x0000FF00u) << 8)
        | ((v & 0x00FF0000u) >> 8)
        | ((v & 0xFF000000u) >> 24);
}

static inline uint64_t kuku_bswap64_u(uint64_t v) {
    return ((uint64_t)kuku_bswap32_u((uint32_t)(v & 0xFFFFFFFFULL)) << 32)
        | (uint64_t)kuku_bswap32_u((uint32_t)(v >> 32));
}

static inline uint16_t kuku_bswap16_u(uint16_t v) {
    return (uint16_t)((v << 8) | (v >> 8));
}

static inline float kuku_decode_pcm_channel_sample(
    const uint8_t *base,
    size_t sampleIndex,
    BOOL isFloat,
    BOOL isBigEndian,
    uint32_t bitsPerChannel
) {
    if (!base) return 0.0f;
    float out = 0.0f;
    if (isFloat && bitsPerChannel == 32) {
        uint32_t raw = 0;
        memcpy(&raw, base + sampleIndex * 4, 4);
        if (isBigEndian) raw = kuku_bswap32_u(raw);
        memcpy(&out, &raw, 4);
    } else if (isFloat && bitsPerChannel == 64) {
        uint64_t raw = 0;
        memcpy(&raw, base + sampleIndex * 8, 8);
        if (isBigEndian) raw = kuku_bswap64_u(raw);
        double d = 0.0;
        memcpy(&d, &raw, 8);
        out = (float)d;
    } else if (!isFloat && bitsPerChannel == 16) {
        uint16_t raw = 0;
        memcpy(&raw, base + sampleIndex * 2, 2);
        if (isBigEndian) raw = kuku_bswap16_u(raw);
        out = (float)((int16_t)raw) / 32768.0f;
    } else if (!isFloat && bitsPerChannel == 32) {
        uint32_t raw = 0;
        memcpy(&raw, base + sampleIndex * 4, 4);
        if (isBigEndian) raw = kuku_bswap32_u(raw);
        out = (float)((double)((int32_t)raw) / 2147483648.0);
    } else if (!isFloat && bitsPerChannel == 24) {
        const uint8_t *p = base + sampleIndex * 3;
        int32_t v = isBigEndian
            ? (int32_t)(((uint32_t)p[0] << 16) | ((uint32_t)p[1] << 8) | (uint32_t)p[2])
            : (int32_t)(((uint32_t)p[2] << 16) | ((uint32_t)p[1] << 8) | (uint32_t)p[0]);
        if (v & 0x00800000) {
            v |= ~0x00FFFFFF;
        }
        out = (float)v / 8388608.0f;
    }
    if (!isfinite(out)) return 0.0f;
    if (out > 1.0f) out = 1.0f;
    if (out < -1.0f) out = -1.0f;
    return out;
}

static inline void kuku_extract_stereo_float_frame(
    const AudioBufferList *abl,
    uint32_t ch,
    BOOL isPlanar,
    BOOL isFloat,
    BOOL isBigEndian,
    uint32_t bitsPerChannel,
    size_t frameIdx,
    float *outL,
    float *outR
) {
    if (isPlanar) {
        const uint8_t *bL = (const uint8_t *)abl->mBuffers[0].mData;
        const uint8_t *bR = (ch > 1 && abl->mNumberBuffers > 1 && abl->mBuffers[1].mData != NULL)
            ? (const uint8_t *)abl->mBuffers[1].mData
            : bL;
        float l = kuku_decode_pcm_channel_sample(bL, frameIdx, isFloat, isBigEndian, bitsPerChannel);
        float r = (bR == bL)
            ? l
            : kuku_decode_pcm_channel_sample(bR, frameIdx, isFloat, isBigEndian, bitsPerChannel);
        *outL = l;
        *outR = r;
    } else {
        const uint8_t *inter = (const uint8_t *)abl->mBuffers[0].mData;
        size_t baseIdx = frameIdx * (size_t)ch;
        float l = kuku_decode_pcm_channel_sample(inter, baseIdx, isFloat, isBigEndian, bitsPerChannel);
        float r = (ch > 1)
            ? kuku_decode_pcm_channel_sample(inter, baseIdx + 1, isFloat, isBigEndian, bitsPerChannel)
            : l;
        *outL = l;
        *outR = r;
    }
}

@interface KukuMacDedicatedAudioCapture : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    os_unfair_lock _lock;
    SCStream *_stream;
    BOOL _active;
    BOOL _starting;
    uint64_t _streamGen;
    uint32_t _boundDisplayId;
    uint64_t _lastOnlineCheckNs;
    uint64_t _streamStartedNs;
    uint64_t _lastStallRebindNs;
    uint32_t _callbacksForStream;
    uint32_t _consecutiveStallRebinds;
    CFAbsoluteTime _lastFailAt;
    dispatch_queue_t _lifecycleQueue;
    dispatch_queue_t _audioQueue;
    int16_t _audioAccum[KUKU_AUDIO_PCM_LEN];
    size_t _audioAccumFrames;
    double _resamplePhase;
    double _lastSrcRate;
    float _prevSampleL;
    float _prevSampleR;
    BOOL _hasPrevSample;
}
- (void)handleAudioSampleBuffer:(CMSampleBufferRef)sampleBuffer;
- (void)resetResamplerOnAudioQueue;
@end

@implementation KukuMacDedicatedAudioCapture

- (instancetype)init {
    self = [super init];
    if (self) {
        _lock = OS_UNFAIR_LOCK_INIT;
        _stream = nil;
        _active = NO;
        _starting = NO;
        _streamGen = 0;
        _boundDisplayId = 0;
        _lastOnlineCheckNs = 0;
        _streamStartedNs = 0;
        _lastStallRebindNs = 0;
        _callbacksForStream = 0;
        _consecutiveStallRebinds = 0;
        _lastFailAt = 0.0;
        dispatch_queue_attr_t serialAutoAttr = dispatch_queue_attr_make_with_autorelease_frequency(
            DISPATCH_QUEUE_SERIAL,
            DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM
        );
        dispatch_queue_attr_t hiAttr = dispatch_queue_attr_make_with_qos_class(
            serialAutoAttr,
            QOS_CLASS_USER_INTERACTIVE,
            0
        );
        _lifecycleQueue = dispatch_queue_create("com.kukuvm.remote.scaudio.lifecycle", serialAutoAttr);
        _audioQueue = dispatch_queue_create("com.kukuvm.remote.scaudio.dedicated", hiAttr);
        _audioAccumFrames = 0;
        _resamplePhase = 0.0;
        _lastSrcRate = 0.0;
        _prevSampleL = 0.0f;
        _prevSampleR = 0.0f;
        _hasPrevSample = NO;
    }
    return self;
}

- (void)resetResamplerOnAudioQueue {
    _audioAccumFrames = 0;
    _resamplePhase = 0.0;
    _lastSrcRate = 0.0;
    _prevSampleL = 0.0f;
    _prevSampleR = 0.0f;
    _hasPrevSample = NO;
}

- (void)handleAudioSampleBuffer:(CMSampleBufferRef)sampleBuffer {
    CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
    if (!fmt) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_NO_FORMAT, 0);
        return;
    }
    const AudioStreamBasicDescription *asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fmt);
    if (!asbd || asbd->mChannelsPerFrame == 0) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_BAD_ASBD, 0);
        return;
    }

    atomic_store_explicit(&g_audio_diag_sample_rate, (uint32_t)llround(asbd->mSampleRate), memory_order_relaxed);
    atomic_store_explicit(&g_audio_diag_channels, (uint32_t)asbd->mChannelsPerFrame, memory_order_relaxed);
    atomic_store_explicit(&g_audio_diag_bits, (uint32_t)asbd->mBitsPerChannel, memory_order_relaxed);
    atomic_store_explicit(&g_audio_diag_flags, (uint32_t)asbd->mFormatFlags, memory_order_relaxed);

    CMItemCount numFrames = CMSampleBufferGetNumSamples(sampleBuffer);
    if (numFrames <= 0) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_ZERO_FRAMES, 0);
        return;
    }

    uint32_t bits = asbd->mBitsPerChannel;
    if (bits != 16 && bits != 24 && bits != 32 && bits != 64) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_BAD_BITS, 0);
        return;
    }
    uint32_t bytesPerSample = bits / 8;

    size_t neededSize = 0;
    OSStatus sizeSt = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sampleBuffer,
        &neededSize,
        NULL,
        0,
        NULL,
        NULL,
        0,
        NULL
    );
    if (sizeSt != noErr || neededSize < sizeof(AudioBufferList) || neededSize > 65536) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_SIZE_QUERY, (int32_t)sizeSt);
        return;
    }

    _Alignas(16) uint8_t stackAbl[sizeof(AudioBufferList) + 16 * sizeof(AudioBuffer)];
    uint8_t *heapAbl = NULL;
    AudioBufferList *abl = NULL;
    size_t ablCap = 0;
    if (neededSize <= sizeof(stackAbl)) {
        memset(stackAbl, 0, neededSize);
        abl = (AudioBufferList *)stackAbl;
        ablCap = neededSize;
    } else {
        heapAbl = (uint8_t *)calloc(1, neededSize);
        if (!heapAbl) {
            kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_ALLOC, 0);
            return;
        }
        abl = (AudioBufferList *)heapAbl;
        ablCap = neededSize;
    }

    // Pass `flags = 0` matching the sizing query: `kuku_decode_pcm_channel_sample` uses unaligned-safe
    // `memcpy`, whereas `kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment` with NULL allocators
    // fails with `kCMSampleBufferError_ArrayTooSmall` (-12737) on ScreenCaptureKit planar Float32 audio.
    CMBlockBufferRef blockBuf = NULL;
    OSStatus st = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sampleBuffer,
        NULL,
        abl,
        ablCap,
        NULL,
        NULL,
        0,
        &blockBuf
    );
    if (st != noErr || abl->mNumberBuffers == 0 || !abl->mBuffers[0].mData) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_GET_ABL, (int32_t)st);
        if (blockBuf) CFRelease(blockBuf);
        if (heapAbl) free(heapAbl);
        return;
    }

    BOOL isFloat = (asbd->mFormatFlags & kAudioFormatFlagIsFloat) != 0;
    BOOL isBigEndian = (asbd->mFormatFlags & kAudioFormatFlagIsBigEndian) != 0;
    uint32_t ch = asbd->mChannelsPerFrame;
    BOOL nonInterleavedFlag = (asbd->mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
    BOOL isPlanar = nonInterleavedFlag || (ch > 1 && abl->mNumberBuffers >= 2);
    size_t frameStride = isPlanar ? (size_t)bytesPerSample : ((size_t)bytesPerSample * (size_t)ch);
    if (frameStride == 0) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_ZERO_STRIDE, 0);
        if (blockBuf) CFRelease(blockBuf);
        if (heapAbl) free(heapAbl);
        return;
    }

    size_t availFrames = (size_t)abl->mBuffers[0].mDataByteSize / frameStride;
    if (isPlanar && ch > 1 && abl->mNumberBuffers > 1 && abl->mBuffers[1].mData != NULL) {
        size_t availR = (size_t)abl->mBuffers[1].mDataByteSize / frameStride;
        if (availR < availFrames) availFrames = availR;
    }
    size_t totalFrames = (size_t)numFrames < availFrames ? (size_t)numFrames : availFrames;
    if (totalFrames == 0) {
        kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_ZERO_TOTAL_FRAMES, 0);
        if (blockBuf) CFRelease(blockBuf);
        if (heapAbl) free(heapAbl);
        return;
    }

    double srcRate = (asbd->mSampleRate >= 8000.0 && asbd->mSampleRate <= 384000.0)
        ? asbd->mSampleRate
        : 48000.0;
    if (fabs(srcRate - _lastSrcRate) > 1.0) {
        _lastSrcRate = srcRate;
        _resamplePhase = 0.0;
        _hasPrevSample = NO;
    }
    double ratio = srcRate / 24000.0;
    if (ratio < 0.25) ratio = 0.25;
    if (ratio > 16.0) ratio = 16.0;

    if (!_hasPrevSample) {
        kuku_extract_stereo_float_frame(
            abl, ch, isPlanar, isFloat, isBigEndian, bits, 0, &_prevSampleL, &_prevSampleR
        );
        _hasPrevSample = YES;
        _resamplePhase = 0.0;
    }

    float prevL = _prevSampleL;
    float prevR = _prevSampleR;
    double maxIdx = (double)(totalFrames - 1);

    while (_resamplePhase <= maxIdx) {
        // Sample at `_resamplePhase` with linear interpolation across buffer boundary (`-1.0` = `prev`)
        float l0 = 0.0f;
        float r0 = 0.0f;
        if (_resamplePhase <= -1.0) {
            l0 = prevL;
            r0 = prevR;
        } else if (_resamplePhase < 0.0) {
            float f0L = 0.0f;
            float f0R = 0.0f;
            kuku_extract_stereo_float_frame(
                abl, ch, isPlanar, isFloat, isBigEndian, bits, 0, &f0L, &f0R
            );
            float t = (float)(_resamplePhase + 1.0);
            l0 = prevL + t * (f0L - prevL);
            r0 = prevR + t * (f0R - prevR);
        } else {
            size_t idx0 = (size_t)_resamplePhase;
            float frac = (float)(_resamplePhase - (double)idx0);
            kuku_extract_stereo_float_frame(
                abl, ch, isPlanar, isFloat, isBigEndian, bits, idx0, &l0, &r0
            );
            if (frac > 1e-4f && idx0 + 1 < totalFrames) {
                float lNext = 0.0f;
                float rNext = 0.0f;
                kuku_extract_stereo_float_frame(
                    abl, ch, isPlanar, isFloat, isBigEndian, bits, idx0 + 1, &lNext, &rNext
                );
                l0 += frac * (lNext - l0);
                r0 += frac * (rNext - r0);
            }
        }

        // 2-tap anti-aliasing low-pass filter when downsampling (`>= 33.6 kHz` -> `24 kHz`)
        if (ratio >= 1.4) {
            double midPos = _resamplePhase - 0.5 * ratio;
            float l1 = 0.0f;
            float r1 = 0.0f;
            if (midPos <= -1.0) {
                l1 = prevL;
                r1 = prevR;
            } else if (midPos < 0.0) {
                float f0L = 0.0f;
                float f0R = 0.0f;
                kuku_extract_stereo_float_frame(
                    abl, ch, isPlanar, isFloat, isBigEndian, bits, 0, &f0L, &f0R
                );
                float t = (float)(midPos + 1.0);
                l1 = prevL + t * (f0L - prevL);
                r1 = prevR + t * (f0R - prevR);
            } else {
                size_t idx1 = (size_t)midPos;
                float frac1 = (float)(midPos - (double)idx1);
                kuku_extract_stereo_float_frame(
                    abl, ch, isPlanar, isFloat, isBigEndian, bits, idx1, &l1, &r1
                );
                if (frac1 > 1e-4f && idx1 + 1 < totalFrames) {
                    float lNext = 0.0f;
                    float rNext = 0.0f;
                    kuku_extract_stereo_float_frame(
                        abl, ch, isPlanar, isFloat, isBigEndian, bits, idx1 + 1, &lNext, &rNext
                    );
                    l1 += frac1 * (lNext - l1);
                    r1 += frac1 * (rNext - r1);
                }
            }
            l0 = 0.5f * (l0 + l1);
            r0 = 0.5f * (r0 + r1);
        }

        float lScaled = l0 * 32767.0f;
        float rScaled = r0 * 32767.0f;
        if (lScaled > 32767.0f) lScaled = 32767.0f;
        if (lScaled < -32768.0f) lScaled = -32768.0f;
        if (rScaled > 32767.0f) rScaled = 32767.0f;
        if (rScaled < -32768.0f) rScaled = -32768.0f;

        _audioAccum[_audioAccumFrames * 2] = (int16_t)llroundf(lScaled);
        _audioAccum[_audioAccumFrames * 2 + 1] = (int16_t)llroundf(rScaled);
        _audioAccumFrames += 1;

        if (_audioAccumFrames >= KUKU_AUDIO_FRAME_SAMPLES) {
            os_unfair_lock_lock(&gAudioRingLock);
            gAudioSeq += 1;
            if (gAudioSeq == 0) gAudioSeq = 1;
            size_t slotIdx;
            if (gAudioCount < KUKU_AUDIO_PCM_RING_CAP) {
                slotIdx = (gAudioHead + gAudioCount) % KUKU_AUDIO_PCM_RING_CAP;
                gAudioCount += 1;
            } else {
                slotIdx = gAudioHead;
                gAudioHead = (gAudioHead + 1) % KUKU_AUDIO_PCM_RING_CAP;
            }
            memcpy(gAudioRing[slotIdx], _audioAccum, sizeof(_audioAccum));
            gAudioRingSeq[slotIdx] = gAudioSeq;
            os_unfair_lock_unlock(&gAudioRingLock);
            atomic_fetch_add_explicit(&g_audio_diag_frames_pushed, 1, memory_order_relaxed);
            atomic_store_explicit(&g_audio_diag_stage, KUKU_AUDIO_DIAG_STAGE_STREAMING, memory_order_release);
            _audioAccumFrames = 0;
        }

        _resamplePhase += ratio;
    }

    kuku_extract_stereo_float_frame(
        abl, ch, isPlanar, isFloat, isBigEndian, bits, totalFrames - 1, &_prevSampleL, &_prevSampleR
    );
    _resamplePhase -= (double)totalFrames;
    if (_resamplePhase < -1.0) {
        _resamplePhase = -1.0;
    }

    if (blockBuf) CFRelease(blockBuf);
    if (heapAbl) free(heapAbl);
}

- (void)stream:(SCStream *)stream
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
        ofType:(SCStreamOutputType)type {
    @autoreleasepool {
        if (@available(macOS 13.0, *)) {
            if (type == SCStreamOutputTypeScreen) {
                return;
            }
            if (type == SCStreamOutputTypeAudio) {
                atomic_fetch_add_explicit(&g_audio_diag_callbacks_rx, 1, memory_order_relaxed);
                if (!sampleBuffer || !CMSampleBufferIsValid(sampleBuffer)) {
                    kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_INVALID_SAMPLE_BUFFER, 0);
                    return;
                }
                os_unfair_lock_lock(&_lock);
                BOOL validStream = (_active && stream == _stream);
                if (validStream) {
                    _callbacksForStream += 1;
                    _consecutiveStallRebinds = 0;
                }
                os_unfair_lock_unlock(&_lock);
                if (validStream) {
                    [self handleAudioSampleBuffer:sampleBuffer];
                } else {
                    kuku_audio_diag_record_drop(KUKU_AUDIO_DROP_INACTIVE_STREAM, 0);
                }
            }
        }
    }
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    @autoreleasepool {
        BOOL wasCurrent = NO;
        os_unfair_lock_lock(&_lock);
        if (stream != nil && stream == _stream) {
            wasCurrent = YES;
            _active = NO;
            _starting = NO;
            _stream = nil;
            _boundDisplayId = 0;
            _streamStartedNs = 0;
            _callbacksForStream = 0;
        }
        os_unfair_lock_unlock(&_lock);
        if (wasCurrent && error != nil) {
            if (kuku_is_sck_user_stopped_error(error)) {
                kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_USER_STOPPED, error.domain, (int32_t)error.code);
            } else if (kuku_is_sck_user_declined_error(error)) {
                kuku_audio_mark_tcc_denied_cooldown();
                kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_TCC_DENIED, error.domain, (int32_t)error.code);
            } else {
                kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_ERROR, error.domain, (int32_t)error.code);
            }
        } else if (wasCurrent) {
            atomic_store_explicit(&g_audio_diag_stage, KUKU_AUDIO_DIAG_STAGE_IDLE, memory_order_release);
        }
        if (kuku_is_sck_user_stopped_error(error)) {
            kuku_handle_user_stopped_stream();
        }
    }
}

@end

static os_unfair_lock gAudioCapSingletonLock = OS_UNFAIR_LOCK_INIT;
static KukuMacDedicatedAudioCapture *gDedicatedAudioCap = nil;

static KukuMacDedicatedAudioCapture *kuku_get_dedicated_audio_capture(void) {
    os_unfair_lock_lock(&gAudioCapSingletonLock);
    if (!gDedicatedAudioCap) {
        gDedicatedAudioCap = [[KukuMacDedicatedAudioCapture alloc] init];
    }
    KukuMacDedicatedAudioCapture *inst = gDedicatedAudioCap;
    os_unfair_lock_unlock(&gAudioCapSingletonLock);
    return inst;
}

int kuku_macos_selftest_audio_planar_f32_decode(
    uint32_t *out_frames_pushed,
    uint32_t *out_early_drops,
    int32_t *out_last_status
) {
    if (out_frames_pushed) *out_frames_pushed = 0;
    if (out_early_drops) *out_early_drops = 0;
    if (out_last_status) *out_last_status = 0;

    @autoreleasepool {
        AudioStreamBasicDescription asbd;
        memset(&asbd, 0, sizeof(asbd));
        asbd.mSampleRate = 48000.0;
        asbd.mFormatID = kAudioFormatLinearPCM;
        asbd.mFormatFlags = kAudioFormatFlagIsFloat
            | kAudioFormatFlagIsPacked
            | kAudioFormatFlagIsNonInterleaved;
        asbd.mBytesPerPacket = 4;
        asbd.mFramesPerPacket = 1;
        asbd.mBytesPerFrame = 4;
        asbd.mChannelsPerFrame = 2;
        asbd.mBitsPerChannel = 32;

        CMAudioFormatDescriptionRef fmt = NULL;
        OSStatus stFmt = CMAudioFormatDescriptionCreate(
            kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &fmt
        );
        if (stFmt != noErr || !fmt) {
            if (fmt) CFRelease(fmt);
            return -1;
        }

        const size_t nFrames = 960;
        float *bufL = (float *)calloc(nFrames, sizeof(float));
        float *bufR = (float *)calloc(nFrames, sizeof(float));
        if (!bufL || !bufR) {
            free(bufL);
            free(bufR);
            CFRelease(fmt);
            return -2;
        }
        for (size_t i = 0; i < nFrames; i++) {
            bufL[i] = 0.25f;
            bufR[i] = -0.25f;
        }

        struct {
            UInt32 mNumberBuffers;
            AudioBuffer mBuffers[2];
        } ablIn;
        ablIn.mNumberBuffers = 2;
        ablIn.mBuffers[0].mNumberChannels = 1;
        ablIn.mBuffers[0].mDataByteSize = (UInt32)(nFrames * sizeof(float));
        ablIn.mBuffers[0].mData = bufL;
        ablIn.mBuffers[1].mNumberChannels = 1;
        ablIn.mBuffers[1].mDataByteSize = (UInt32)(nFrames * sizeof(float));
        ablIn.mBuffers[1].mData = bufR;

        CMSampleBufferRef sbuf = NULL;
        OSStatus stCreate = CMAudioSampleBufferCreateWithPacketDescriptions(
            kCFAllocatorDefault,
            NULL,
            false,
            NULL,
            NULL,
            fmt,
            (CMItemCount)nFrames,
            CMTimeMake(0, 48000),
            NULL,
            &sbuf
        );
        if (stCreate != noErr || !sbuf) {
            if (sbuf) CFRelease(sbuf);
            free(bufL);
            free(bufR);
            CFRelease(fmt);
            return -3;
        }

        OSStatus stData = CMSampleBufferSetDataBufferFromAudioBufferList(
            sbuf,
            kCFAllocatorDefault,
            kCFAllocatorDefault,
            0,
            (AudioBufferList *)&ablIn
        );
        if (stData != noErr) {
            CFRelease(sbuf);
            free(bufL);
            free(bufR);
            CFRelease(fmt);
            return -4;
        }

        uint32_t savedStage = atomic_load_explicit(&g_audio_diag_stage, memory_order_acquire);
        uint64_t savedPushed = atomic_load_explicit(&g_audio_diag_frames_pushed, memory_order_acquire);
        uint64_t savedDrops = atomic_load_explicit(&g_audio_diag_early_drops, memory_order_acquire);
        uint32_t savedRate = atomic_load_explicit(&g_audio_diag_sample_rate, memory_order_acquire);
        uint32_t savedCh = atomic_load_explicit(&g_audio_diag_channels, memory_order_acquire);
        uint32_t savedBits = atomic_load_explicit(&g_audio_diag_bits, memory_order_acquire);
        uint32_t savedFlags = atomic_load_explicit(&g_audio_diag_flags, memory_order_acquire);
        int32_t savedDropStatus = atomic_load_explicit(&g_audio_diag_last_drop_status, memory_order_acquire);
        uint32_t savedDropReason = atomic_load_explicit(&g_audio_diag_last_drop_reason, memory_order_acquire);

        os_unfair_lock_lock(&gAudioRingLock);
        size_t savedHead = gAudioHead;
        size_t savedCount = gAudioCount;
        uint32_t savedSeq = gAudioSeq;
        os_unfair_lock_unlock(&gAudioRingLock);

        KukuMacDedicatedAudioCapture *localCap = [[KukuMacDedicatedAudioCapture alloc] init];
        [localCap handleAudioSampleBuffer:sbuf];

        uint64_t afterPushed = atomic_load_explicit(&g_audio_diag_frames_pushed, memory_order_acquire);
        uint64_t afterDrops = atomic_load_explicit(&g_audio_diag_early_drops, memory_order_acquire);
        int32_t afterDropStatus = atomic_load_explicit(&g_audio_diag_last_drop_status, memory_order_acquire);

        if (out_frames_pushed) {
            *out_frames_pushed = (uint32_t)(afterPushed >= savedPushed ? (afterPushed - savedPushed) : 0);
        }
        if (out_early_drops) {
            *out_early_drops = (uint32_t)(afterDrops >= savedDrops ? (afterDrops - savedDrops) : 0);
        }
        if (out_last_status) {
            *out_last_status = afterDropStatus;
        }

        os_unfair_lock_lock(&gAudioRingLock);
        gAudioHead = savedHead;
        gAudioCount = savedCount;
        gAudioSeq = savedSeq;
        os_unfair_lock_unlock(&gAudioRingLock);

        atomic_store_explicit(&g_audio_diag_stage, savedStage, memory_order_release);
        atomic_store_explicit(&g_audio_diag_frames_pushed, savedPushed, memory_order_release);
        atomic_store_explicit(&g_audio_diag_early_drops, savedDrops, memory_order_release);
        atomic_store_explicit(&g_audio_diag_sample_rate, savedRate, memory_order_release);
        atomic_store_explicit(&g_audio_diag_channels, savedCh, memory_order_release);
        atomic_store_explicit(&g_audio_diag_bits, savedBits, memory_order_release);
        atomic_store_explicit(&g_audio_diag_flags, savedFlags, memory_order_release);
        atomic_store_explicit(&g_audio_diag_last_drop_status, savedDropStatus, memory_order_release);
        atomic_store_explicit(&g_audio_diag_last_drop_reason, savedDropReason, memory_order_release);

        CFRelease(sbuf);
        free(bufL);
        free(bufR);
        CFRelease(fmt);
        return 0;
    }
}

#define KUKU_MAX_CONCURRENT_DISPLAYS 4
#define KUKU_SECONDARY_IDLE_REAP_NS (15ULL * 1000000000ULL)
#define KUKU_EXCLUSION_BACKOFF_BASE_NS (250ULL * 1000000ULL)
#define KUKU_RGBA_SUBSCRIBER_HOLD_NS (3ULL * 1000000000ULL)

static _Atomic uint64_t gExclusionGen = 1;
static _Atomic uint64_t gMacos12AppSnapshotGen = 1;
static _Atomic uint32_t gMacos12DelayedBumpPending = 0;
static const uint64_t KUKU_MACOS12_PID_SCAN_INTERVAL_NS = 1500000000ULL;
static BOOL kuku_is_own_excluded_window_title(NSString * _Nullable title);

static BOOL kuku_is_host_guard_window_title(NSString * _Nullable title) {
    if (!title || title.length == 0) {
        return NO;
    }
    return [title isEqualToString:@"KuKu 远程安全提示"]
        || [title rangeOfString:@"KuKu 远程安全提示"].location != NSNotFound;
}

static os_unfair_lock gHostGuardDodgeLock = OS_UNFAIR_LOCK_INIT;
static uint64_t gHostGuardSyncedExclGen = 0;
static BOOL gHostGuardKnownVisible = NO;
static CGRect gHostGuardQuartzRect = { {0, 0}, {0, 0} };
static BOOL gHostGuardDodgeActive = NO;
static CGRect gHostGuardHomeQuartzRect = { {0, 0}, {0, 0} };
static uint64_t gHostGuardLastHitNs = 0;
static BOOL gHostGuardRestoreScheduled = NO;
static BOOL gHostGuardInternalMove = NO;

static void kuku_compute_host_guard_dodge_pos_c(
    int32_t wl,
    int32_t wt,
    int32_t wr,
    int32_t wb,
    int32_t cur_x,
    int32_t cur_y,
    int32_t win_w,
    int32_t win_h,
    int32_t ptr_x,
    int32_t ptr_y,
    int32_t *out_x,
    int32_t *out_y
) {
    int32_t w = win_w < 80 ? 80 : win_w;
    int32_t h = win_h < 24 ? 24 : win_h;
    int32_t min_x = wl + 16;
    int32_t max_x = wr - w - 16;
    if (max_x < min_x) max_x = min_x;
    int32_t min_y = wt + 12;
    int32_t max_y = wb - h - 16;
    if (max_y < min_y) max_y = min_y;
    int32_t mid_y = wt + (wb - wt) / 2;

    int32_t keep_x = cur_x < min_x ? min_x : (cur_x > max_x ? max_x : cur_x);
    int32_t keep_y = cur_y < min_y ? min_y : (cur_y > max_y ? max_y : cur_y);

    int32_t down_y_a = ptr_y + 24;
    int32_t down_y_b = cur_y + h + 16;
    int32_t down_y = down_y_a > down_y_b ? down_y_a : down_y_b;
    int32_t up_y_a = ptr_y - h - 24;
    int32_t up_y_b = cur_y - h - 16;
    int32_t up_y = up_y_a < up_y_b ? up_y_a : up_y_b;

    if (cur_y > wt + 80 && up_y >= min_y && !(ptr_x >= keep_x - 8 && ptr_x <= keep_x + w + 8 && ptr_y >= up_y - 8 && ptr_y <= up_y + h + 8)) {
        *out_x = keep_x;
        *out_y = up_y;
        return;
    }
    if (down_y <= max_y && down_y <= mid_y && !(ptr_x >= keep_x - 8 && ptr_x <= keep_x + w + 8 && ptr_y >= down_y - 8 && ptr_y <= down_y + h + 8)) {
        *out_x = keep_x;
        *out_y = down_y;
        return;
    }
    if (up_y >= min_y && !(ptr_x >= keep_x - 8 && ptr_x <= keep_x + w + 8 && ptr_y >= up_y - 8 && ptr_y <= up_y + h + 8)) {
        *out_x = keep_x;
        *out_y = up_y;
        return;
    }
    int32_t left_x = cur_x - w - 24;
    if (left_x < min_x) left_x = min_x;
    if (!(ptr_x >= left_x - 8 && ptr_x <= left_x + w + 8 && ptr_y >= keep_y - 8 && ptr_y <= keep_y + h + 8)) {
        *out_x = left_x;
        *out_y = keep_y;
        return;
    }
    int32_t right_x = cur_x + w + 24;
    if (right_x > max_x) right_x = max_x;
    if (!(ptr_x >= right_x - 8 && ptr_x <= right_x + w + 8 && ptr_y >= keep_y - 8 && ptr_y <= keep_y + h + 8)) {
        *out_x = right_x;
        *out_y = keep_y;
        return;
    }
    if (cur_y + h / 2 >= mid_y) {
        int32_t fy = wt + 44;
        if (fy < min_y) fy = min_y;
        if (fy > max_y) fy = max_y;
        *out_x = keep_x;
        *out_y = fy;
    } else {
        *out_x = keep_x;
        *out_y = max_y;
    }
}

static CGFloat kuku_primary_screen_height_on_main(void) {
    NSArray<NSScreen *> *screens = [NSScreen screens];
    if (screens.count > 0) {
        return screens.firstObject.frame.size.height;
    }
    return CGDisplayBounds(CGMainDisplayID()).size.height;
}

static CGRect kuku_cocoa_rect_to_quartz(NSRect f, CGFloat primaryH) {
    return CGRectMake(f.origin.x, primaryH - (f.origin.y + f.size.height), f.size.width, f.size.height);
}

static NSWindow * _Nullable kuku_find_visible_host_guard_window_on_main(void) {
    if (NSApp == nil) {
        return nil;
    }
    for (NSWindow *w in NSApp.windows) {
        if (w.isVisible && kuku_is_host_guard_window_title(w.title)) {
            return w;
        }
    }
    return nil;
}

static void kuku_refresh_host_guard_rect_on_main(NSWindow * _Nullable w, BOOL forceHidden) {
    CGFloat primaryH = kuku_primary_screen_height_on_main();
    BOOL visible = (!forceHidden && w != nil && w.isVisible);
    CGRect qRect = visible ? kuku_cocoa_rect_to_quartz(w.frame, primaryH) : CGRectZero;
    uint64_t curGen = atomic_load_explicit(&gExclusionGen, memory_order_acquire);
    os_unfair_lock_lock(&gHostGuardDodgeLock);
    gHostGuardSyncedExclGen = curGen;
    gHostGuardKnownVisible = visible;
    gHostGuardQuartzRect = qRect;
    if (visible && !gHostGuardDodgeActive) {
        gHostGuardHomeQuartzRect = qRect;
    }
    os_unfair_lock_unlock(&gHostGuardDodgeLock);
}

static void kuku_schedule_host_guard_restore_on_main(void) {
    os_unfair_lock_lock(&gHostGuardDodgeLock);
    if (gHostGuardRestoreScheduled) {
        os_unfair_lock_unlock(&gHostGuardDodgeLock);
        return;
    }
    gHostGuardRestoreScheduled = YES;
    os_unfair_lock_unlock(&gHostGuardDodgeLock);

    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(250ULL * 1000000ULL)), dispatch_get_main_queue(), ^{
        @autoreleasepool {
            NSWindow *guardWin = kuku_find_visible_host_guard_window_on_main();
            if (guardWin == nil) {
                os_unfair_lock_lock(&gHostGuardDodgeLock);
                gHostGuardDodgeActive = NO;
                gHostGuardKnownVisible = NO;
                gHostGuardQuartzRect = CGRectZero;
                gHostGuardRestoreScheduled = NO;
                os_unfair_lock_unlock(&gHostGuardDodgeLock);
                return;
            }
            CGPoint cur = CGPointMake(-99999.0, -99999.0);
            CGEventRef ev = CGEventCreate(NULL);
            if (ev != NULL) {
                cur = CGEventGetLocation(ev);
                CFRelease(ev);
            }
            uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            CGRect homeQ = CGRectZero;
            BOOL shouldReschedule = NO;
            BOOL shouldRestore = NO;
            os_unfair_lock_lock(&gHostGuardDodgeLock);
            if (!gHostGuardDodgeActive) {
                gHostGuardRestoreScheduled = NO;
            } else if (CGRectContainsPoint(CGRectInset(gHostGuardHomeQuartzRect, -16.0, -16.0), cur)) {
                gHostGuardLastHitNs = nowNs;
                shouldReschedule = YES;
            } else if (nowNs > gHostGuardLastHitNs && (nowNs - gHostGuardLastHitNs) < (900ULL * 1000000ULL)) {
                shouldReschedule = YES;
            } else {
                homeQ = gHostGuardHomeQuartzRect;
                gHostGuardDodgeActive = NO;
                gHostGuardRestoreScheduled = NO;
                shouldRestore = YES;
            }
            if (shouldReschedule) {
                gHostGuardRestoreScheduled = NO;
            }
            os_unfair_lock_unlock(&gHostGuardDodgeLock);

            if (shouldReschedule) {
                kuku_schedule_host_guard_restore_on_main();
                return;
            }
            if (shouldRestore) {
                CGFloat primaryH = kuku_primary_screen_height_on_main();
                NSScreen *scr = guardWin.screen ?: [NSScreen mainScreen] ?: NSScreen.screens.firstObject;
                NSRect f = guardWin.frame;
                CGFloat targetX = homeQ.origin.x;
                CGFloat targetY = homeQ.origin.y;
                if (scr != nil) {
                    CGRect workQ = kuku_cocoa_rect_to_quartz(scr.visibleFrame, primaryH);
                    CGFloat minX = workQ.origin.x + 8.0;
                    CGFloat maxX = workQ.origin.x + workQ.size.width - f.size.width - 12.0;
                    if (maxX < minX) maxX = minX;
                    CGFloat minY = workQ.origin.y + 8.0;
                    CGFloat maxY = workQ.origin.y + workQ.size.height - f.size.height - 8.0;
                    if (maxY < minY) maxY = minY;
                    if (targetX < minX) targetX = minX;
                    if (targetX > maxX) targetX = maxX;
                    if (targetY < minY) targetY = minY;
                    if (targetY > maxY) targetY = maxY;
                }
                gHostGuardInternalMove = YES;
                [guardWin setFrameOrigin:NSMakePoint(targetX, primaryH - targetY - f.size.height)];
                gHostGuardInternalMove = NO;
                guardWin.ignoresMouseEvents = NO;
                kuku_refresh_host_guard_rect_on_main(guardWin, NO);
            } else {
                guardWin.ignoresMouseEvents = NO;
            }
        }
    });
}

void kuku_macos_bump_exclusion_gen(void) {
    atomic_fetch_add_explicit(&gExclusionGen, 1, memory_order_release);
}

static void kuku_ensure_exclusion_window_observers(void) {
    static dispatch_once_t sExclObsOnce;
    dispatch_once(&sExclObsOnce, ^{
        dispatch_async(dispatch_get_main_queue(), ^{
            @autoreleasepool {
                NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
                NSOperationQueue *mq = [NSOperationQueue mainQueue];
                void (^onWinEvt)(NSNotification *) = ^(NSNotification *note) {
                    if ([note.object isKindOfClass:[NSWindow class]]) {
                        NSWindow *w = (NSWindow *)note.object;
                        if (kuku_is_own_excluded_window_title(w.title)) {
                            kuku_macos_bump_exclusion_gen();
                        }
                        if (kuku_is_host_guard_window_title(w.title)) {
                            BOOL closing = [note.name isEqualToString:NSWindowWillCloseNotification];
                            kuku_refresh_host_guard_rect_on_main(closing ? nil : w, closing);
                        }
                    }
                };
                void (^onWinGeomEvt)(NSNotification *) = ^(NSNotification *note) {
                    if (gHostGuardInternalMove) {
                        return;
                    }
                    if ([note.object isKindOfClass:[NSWindow class]]) {
                        NSWindow *w = (NSWindow *)note.object;
                        if (kuku_is_host_guard_window_title(w.title)) {
                            kuku_refresh_host_guard_rect_on_main(w, NO);
                        }
                    }
                };
                [nc addObserverForName:NSWindowDidChangeOcclusionStateNotification object:nil queue:mq usingBlock:onWinEvt];
                [nc addObserverForName:NSWindowWillCloseNotification object:nil queue:mq usingBlock:onWinEvt];
                [nc addObserverForName:NSWindowDidMoveNotification object:nil queue:mq usingBlock:onWinGeomEvt];
                [nc addObserverForName:NSWindowDidResizeNotification object:nil queue:mq usingBlock:onWinGeomEvt];
            }
        });
    });
}

static inline BOOL kuku_is_macos12_sck_workaround_active(void) {
    if (@available(macOS 13.0, *)) {
        return NO;
    }
    if (@available(macOS 12.3, *)) {
        return YES;
    }
    return NO;
}

static void kuku_ensure_macos12_app_observers(void) {
    if (!kuku_is_macos12_sck_workaround_active()) {
        return;
    }
    static dispatch_once_t sMacos12AppObsOnce;
    dispatch_once(&sMacos12AppObsOnce, ^{
        dispatch_async(dispatch_get_main_queue(), ^{
            @autoreleasepool {
                NSNotificationCenter *wsnc = [[NSWorkspace sharedWorkspace] notificationCenter];
                [wsnc addObserverForName:NSWorkspaceDidLaunchApplicationNotification
                                  object:nil
                                   queue:[NSOperationQueue mainQueue]
                              usingBlock:^(NSNotification *note) {
                    (void)note;
                    atomic_fetch_add_explicit(&gMacos12AppSnapshotGen, 1, memory_order_release);
                    uint32_t expected = 0;
                    if (atomic_compare_exchange_strong_explicit(
                            &gMacos12DelayedBumpPending,
                            &expected,
                            1,
                            memory_order_acq_rel,
                            memory_order_acquire)) {
                        dispatch_after(
                            dispatch_time(DISPATCH_TIME_NOW, (int64_t)(400 * NSEC_PER_MSEC)),
                            dispatch_get_main_queue(),
                            ^{
                                atomic_store_explicit(&gMacos12DelayedBumpPending, 0, memory_order_release);
                                atomic_fetch_add_explicit(&gMacos12AppSnapshotGen, 1, memory_order_release);
                            }
                        );
                    }
                }];
            }
        });
    });
}

void kuku_macos_clear_host_guard_dodge_state(void) {
    os_unfair_lock_lock(&gHostGuardDodgeLock);
    gHostGuardDodgeActive = NO;
    gHostGuardSyncedExclGen = 0;
    os_unfair_lock_unlock(&gHostGuardDodgeLock);
    if (NSApp == nil) {
        return;
    }
    void (^resetBlock)(void) = ^{
        @autoreleasepool {
            NSWindow *guardWin = kuku_find_visible_host_guard_window_on_main();
            if (guardWin != nil) {
                guardWin.ignoresMouseEvents = NO;
                kuku_refresh_host_guard_rect_on_main(guardWin, NO);
            } else {
                kuku_refresh_host_guard_rect_on_main(nil, YES);
            }
        }
    };
    if (pthread_main_np() != 0) {
        resetBlock();
    } else {
        dispatch_async(dispatch_get_main_queue(), resetBlock);
    }
}

void kuku_macos_dodge_host_guard_for_remote_point(double gx, double gy) {
    kuku_ensure_exclusion_window_observers();
    uint64_t curGen = atomic_load_explicit(&gExclusionGen, memory_order_acquire);
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    CGPoint pt = CGPointMake((CGFloat)gx, (CGFloat)gy);

    os_unfair_lock_lock(&gHostGuardDodgeLock);
    if (gHostGuardDodgeActive && CGRectContainsPoint(CGRectInset(gHostGuardHomeQuartzRect, -16.0, -16.0), pt)) {
        gHostGuardLastHitNs = nowNs;
    }
    if (gHostGuardSyncedExclGen == curGen) {
        if (!gHostGuardKnownVisible || !CGRectContainsPoint(CGRectInset(gHostGuardQuartzRect, -10.0, -10.0), pt)) {
            os_unfair_lock_unlock(&gHostGuardDodgeLock);
            return;
        }
    }
    os_unfair_lock_unlock(&gHostGuardDodgeLock);

    if (NSApp == nil) {
        return;
    }

    void (^dodgeWork)(void) = ^{
        @autoreleasepool {
            NSWindow *guardWin = kuku_find_visible_host_guard_window_on_main();
            if (guardWin == nil) {
                kuku_refresh_host_guard_rect_on_main(nil, YES);
                return;
            }
            CGFloat primaryH = kuku_primary_screen_height_on_main();
            NSRect f = guardWin.frame;
            CGRect qRect = kuku_cocoa_rect_to_quartz(f, primaryH);
            uint64_t liveGen = atomic_load_explicit(&gExclusionGen, memory_order_acquire);
            os_unfair_lock_lock(&gHostGuardDodgeLock);
            gHostGuardSyncedExclGen = liveGen;
            gHostGuardKnownVisible = YES;
            gHostGuardQuartzRect = qRect;
            if (!gHostGuardDodgeActive) {
                gHostGuardHomeQuartzRect = qRect;
            }
            os_unfair_lock_unlock(&gHostGuardDodgeLock);

            if (!CGRectContainsPoint(CGRectInset(qRect, -10.0, -10.0), pt)) {
                return;
            }
            guardWin.ignoresMouseEvents = YES;
            NSScreen *scr = guardWin.screen ?: [NSScreen mainScreen] ?: NSScreen.screens.firstObject;
            CGRect workQ = scr != nil
                ? kuku_cocoa_rect_to_quartz(scr.visibleFrame, primaryH)
                : CGDisplayBounds(CGMainDisplayID());

            uint64_t hitNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            os_unfair_lock_lock(&gHostGuardDodgeLock);
            if (!gHostGuardDodgeActive) {
                gHostGuardHomeQuartzRect = qRect;
                gHostGuardDodgeActive = YES;
            }
            gHostGuardLastHitNs = hitNs;
            os_unfair_lock_unlock(&gHostGuardDodgeLock);

            int32_t newQx = (int32_t)llround(qRect.origin.x);
            int32_t newQy = (int32_t)llround(qRect.origin.y);
            kuku_compute_host_guard_dodge_pos_c(
                (int32_t)llround(workQ.origin.x),
                (int32_t)llround(workQ.origin.y),
                (int32_t)llround(workQ.origin.x + workQ.size.width),
                (int32_t)llround(workQ.origin.y + workQ.size.height),
                (int32_t)llround(qRect.origin.x),
                (int32_t)llround(qRect.origin.y),
                (int32_t)llround(f.size.width),
                (int32_t)llround(f.size.height),
                (int32_t)llround(gx),
                (int32_t)llround(gy),
                &newQx,
                &newQy
            );

            gHostGuardInternalMove = YES;
            [guardWin setFrameOrigin:NSMakePoint((CGFloat)newQx, primaryH - (CGFloat)newQy - f.size.height)];
            gHostGuardInternalMove = NO;

            CGRect newQRect = CGRectMake((CGFloat)newQx, (CGFloat)newQy, f.size.width, f.size.height);
            os_unfair_lock_lock(&gHostGuardDodgeLock);
            gHostGuardQuartzRect = newQRect;
            os_unfair_lock_unlock(&gHostGuardDodgeLock);

            if (!CGRectContainsPoint(CGRectInset(newQRect, -4.0, -4.0), pt)) {
                guardWin.ignoresMouseEvents = NO;
            }
            kuku_schedule_host_guard_restore_on_main();
        }
    };

    if (pthread_main_np() != 0) {
        dodgeWork();
    } else {
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_main_queue(), ^{
            dodgeWork();
            dispatch_semaphore_signal(sem);
        });
        dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(15ULL * 1000000ULL)));
    }
}

static NSMutableDictionary<NSNumber *, KukuMacCaptureOutput *> *gCapturesByDisplay = nil;
static uint32_t gPrimaryDisplayId = 0;
static BOOL gDefaultPreferH264 = YES;
static BOOL gDefaultPreferHevc = NO;
static uint32_t gDefaultBitrateBps = 24000000;
static float gDefaultSpatialQuality = 0.91f;
static uint8_t gDefaultQpMin = 14;
static uint8_t gDefaultQpMax = 28;
static uint32_t gDefaultMaxShortEdge = 0;
static uint32_t gDefaultTargetFps = 60;
static BOOL gDefaultFpsExplicitlySet = NO;
static dispatch_queue_t gReaperQueue = nil;
static dispatch_source_t gIdleReaperTimer = nil;

static os_unfair_lock gInitLock = OS_UNFAIR_LOCK_INIT;
static os_unfair_lock gPermProbeLock = OS_UNFAIR_LOCK_INIT;
static volatile int gScreenCaptureConfirmed = 0;
static volatile int gScreenCaptureRequested = 0;
static volatile int gLegacyDefaultsCleaned = 0;
static CFAbsoluteTime gLastA11yPromptAt = 0.0;
static CFAbsoluteTime gLastSckStartFailAt = 0.0;

static BOOL kuku_is_sck_permission_denied_error(NSError * _Nullable error) {
    if (!error) {
        return NO;
    }
    NSString *domain = error.domain;
    NSInteger code = error.code;
    // `SCStreamErrorDomain` (@"com.apple.ScreenCaptureKit.SCStreamErrorDomain"):
    // -3801 (`SCStreamErrorUserDeclined`), -3802 (`SCStreamErrorFailedToStart`).
    if ([domain isEqualToString:@"com.apple.ScreenCaptureKit.SCStreamErrorDomain"]
        && (code == -3801 || code == -3802)) {
        return YES;
    }
    if (code == -3801) {
        return YES;
    }
    NSString *desc = error.localizedDescription;
    if (desc && ([desc localizedCaseInsensitiveContainsString:@"declined"]
        || [desc localizedCaseInsensitiveContainsString:@"permission"]
        || [desc localizedCaseInsensitiveContainsString:@"not authorized"]
        || [desc localizedCaseInsensitiveContainsString:@"screen recording"])) {
        return YES;
    }
    return NO;
}

static void kuku_apply_stream_output_locked(KukuMacCaptureOutput *cap, BOOL refreshImmediateFrame) {
    if (!(@available(macOS 12.3, *))) {
        return;
    }
    if (!cap || !cap->_active || cap->_stream == nil) {
        return;
    }
    uint32_t curW = 0;
    uint32_t curH = 0;
    if (cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
        kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, cap->_preferHevc, &curW, &curH);
    } else {
        curW = cap->_vtWidth > 0 ? cap->_vtWidth : cap->_width;
        curH = cap->_vtHeight > 0 ? cap->_vtHeight : cap->_height;
    }
    if (curW < 240 || curH < 240) {
        return;
    }
    uint32_t curFps = cap->_streamCfgFps >= cap->_targetFps ? cap->_streamCfgFps : cap->_targetFps;
    if (curFps < 10) curFps = 10;
    cap->_streamCfgFps = curFps;
    cap->_lastStreamFpsUpdateNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    BOOL useNv12 = cap->_preferH264;
    BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
    SCStream *activeStream = cap->_stream;
    SCContentFilter *activeFilter = cap->_activeFilter;
    uint64_t expectedGen = cap->_streamGen;
    cap->_forceKeyframe = YES;
    cap->_idleSettleLeft = 3;

    SCStreamConfiguration *cfg = kuku_build_scstream_config(curW, curH, curFps, showCursor, useNv12);

    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        @autoreleasepool {
            [activeStream updateConfiguration:cfg completionHandler:^(NSError * _Nullable err) {
                @autoreleasepool {
                    if (err) {
                        return;
                    }
                    os_unfair_lock_lock(&cap->_lock);
                    if (cap->_active && cap->_streamGen == expectedGen && cap->_stream == activeStream) {
                        cap->_configuredOutW = curW;
                        cap->_configuredOutH = curH;
                    }
                    os_unfair_lock_unlock(&cap->_lock);
                    if (refreshImmediateFrame && activeFilter != nil) {
                        if (kuku_macos_at_least(14)) {
                            kuku_capture_single_shot_if_available(activeFilter, cfg, ^(CMSampleBufferRef _Nullable sample, NSError * _Nullable shotErr) {
                                @autoreleasepool {
                                    if (!shotErr && sample != NULL) {
                                        CFRetain(sample);
                                        dispatch_async(cap->_sampleQueue, ^{
                                            os_unfair_lock_lock(&cap->_lock);
                                            BOOL sameGen = (cap->_active && cap->_streamGen == expectedGen && cap->_stream == activeStream);
                                            if (sameGen) {
                                                cap->_forceKeyframe = YES;
                                            }
                                            os_unfair_lock_unlock(&cap->_lock);
                                            if (sameGen) {
                                                [cap ingestScreenSampleBuffer:sample fromStream:activeStream];
                                            }
                                            CFRelease(sample);
                                        });
                                    }
                                }
                            });
                        }
                    }
                }
            }];
        }
    });
}

static os_unfair_lock gBlackoutLock = OS_UNFAIR_LOCK_INIT;
static NSMutableArray<NSWindow *> *gBlackoutWindows = nil;
static NSMutableSet<NSNumber *> *gBlackoutWindowIds = nil;
static id gBlackoutGlobalMonitor = nil;
static id gBlackoutLocalMonitor = nil;
static id gBlackoutScreenObserver = nil;
static BOOL gBlackoutEnabled = NO;
static uint64_t gBlackoutGen = 0;

static inline uint32_t kuku_resolve_display_id(uint32_t display_id) {
    if (display_id != 0) {
        return display_id;
    }
    uint32_t mainId = CGMainDisplayID();
    return mainId != 0 ? mainId : 1u;
}

static void kuku_teardown_capture_instance_body(KukuMacCaptureOutput *cap) {
    if (!cap) {
        return;
    }
    SCStream *oldStream = nil;
    void *oldLegacyStream = NULL;
    dispatch_source_t oldFallbackTimer = nil;
    CVPixelBufferRef oldPb = NULL;
    dispatch_semaphore_t pendingSem = nil;
    os_unfair_lock_lock(&cap->_lock);
    cap->_streamGen += 1;
    oldStream = cap->_stream;
    oldLegacyStream = cap->_legacyCgStream;
    oldFallbackTimer = cap->_legacyFallbackTimer;
    oldPb = cap->_lastPixelBuf;
    pendingSem = cap->_firstFrameSem;
    cap->_lastPixelBuf = NULL;
    cap->_stream = nil;
    cap->_activeFilter = nil;
    cap->_legacyCgStream = NULL;
    cap->_legacyFallbackTimer = nil;
    cap->_excludedWindowIds = nil;
    cap->_checkedMacos12AppGen = 0;
    cap->_lastMacos12PidScanNs = 0;
    cap->_macos12KnownOnScreenPids = nil;
    cap->_filterRefreshPending = NO;
    cap->_firstFrameSem = nil;
    cap->_active = NO;
    cap->_configuredOutW = 0;
    cap->_configuredOutH = 0;
    cap->_forceKeyframe = YES;
    cap->_awaitingKeyframe = NO;
    cap->_idrDispatchPending = NO;
    cap->_lastOverflowIdrNs = 0;
    cap->_highestTakenSeq = 0;
    [cap clearH264RingLocked];
    os_unfair_lock_unlock(&cap->_lock);
    os_unfair_lock_lock(&cap->_vtLock);
    cap->_invalidated = YES;
    os_unfair_lock_unlock(&cap->_vtLock);
    if (pendingSem) {
        dispatch_semaphore_signal(pendingSem);
    }
    if (oldPb) {
        CVPixelBufferRelease(oldPb);
    }
    if (oldStream) {
        if (@available(macOS 12.3, *)) {
            NSError *rmErr = nil;
            [oldStream removeStreamOutput:cap type:SCStreamOutputTypeScreen error:&rmErr];
            (void)rmErr;
            dispatch_semaphore_t stopSem = dispatch_semaphore_create(0);
            [oldStream stopCaptureWithCompletionHandler:^(NSError * _Nullable err) {
                (void)err;
                dispatch_semaphore_signal(stopSem);
            }];
            dispatch_semaphore_wait(stopSem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(500 * NSEC_PER_MSEC)));
        }
    }
    kuku_stop_legacy_cgstream(oldLegacyStream, oldFallbackTimer);
    if (cap->_sampleQueue) {
        dispatch_sync(cap->_sampleQueue, ^{});
    }
    [cap teardownVtSessionWithPermanentInvalidation:YES];
    os_unfair_lock_lock(&cap->_lock);
    if (cap->_rgbaBuf) {
        free(cap->_rgbaBuf);
        cap->_rgbaBuf = NULL;
    }
    cap->_rgbaCap = 0;
    cap->_width = 0;
    cap->_height = 0;
    cap->_seq = 0;
    os_unfair_lock_unlock(&cap->_lock);
}

static void kuku_reap_idle_secondary_captures(void) {
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    kuku_maybe_reap_idle_dedicated_audio(nowNs);
    NSMutableArray<KukuMacCaptureOutput *> *toStop = [NSMutableArray array];

    os_unfair_lock_lock(&gInitLock);
    if (gCapturesByDisplay.count > 0) {
        uint32_t primaryDid = gPrimaryDisplayId;
        NSArray<NSNumber *> *keys = [gCapturesByDisplay allKeys];
        for (NSNumber *key in keys) {
            uint32_t did = [key unsignedIntValue];
            uint64_t reapThresholdNs = (did == primaryDid)
                ? KUKU_PRIMARY_IDLE_REAP_NS
                : KUKU_SECONDARY_IDLE_REAP_NS;
            KukuMacCaptureOutput *cap = gCapturesByDisplay[key];
            if (!cap) {
                continue;
            }
            os_unfair_lock_lock(&cap->_lock);
            uint64_t lastPoll = cap->_lastPollNs;
            BOOL isIdle = (lastPoll == 0 || (nowNs > lastPoll && (nowNs - lastPoll) > reapThresholdNs));
            os_unfair_lock_unlock(&cap->_lock);
            if (isIdle) {
                [toStop addObject:cap];
                [gCapturesByDisplay removeObjectForKey:key];
                if (did == primaryDid) {
                    gPrimaryDisplayId = 0;
                }
            }
        }
        if (toStop.count > 0 && gCapturesByDisplay.count == 0) {
            gDefaultMaxShortEdge = 0;
        }
    }
    os_unfair_lock_unlock(&gInitLock);

    for (KukuMacCaptureOutput *victim in toStop) {
        dispatch_async(victim->_lifecycleQueue, ^{
            kuku_teardown_capture_instance_body(victim);
        });
    }
}

static void kuku_ensure_capture_map_locked(void) {
    if (!gCapturesByDisplay) {
        gCapturesByDisplay = [[NSMutableDictionary alloc] initWithCapacity:KUKU_MAX_CONCURRENT_DISPLAYS];
    }
    if (!gIdleReaperTimer) {
        dispatch_queue_attr_t reaperAttr = dispatch_queue_attr_make_with_autorelease_frequency(
            DISPATCH_QUEUE_SERIAL,
            DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM
        );
        gReaperQueue = dispatch_queue_create("com.kukuvm.remote.screaper", reaperAttr);
        gIdleReaperTimer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, gReaperQueue);
        if (gIdleReaperTimer) {
            dispatch_source_set_timer(
                gIdleReaperTimer,
                dispatch_time(DISPATCH_TIME_NOW, (int64_t)(3 * NSEC_PER_SEC)),
                3 * NSEC_PER_SEC,
                1 * NSEC_PER_SEC
            );
            dispatch_source_set_event_handler(gIdleReaperTimer, ^{
                kuku_reap_idle_secondary_captures();
            });
            dispatch_resume(gIdleReaperTimer);
        }
    }
}

static KukuMacCaptureOutput *kuku_get_or_create_capture_for_display(uint32_t display_id, BOOL markPrimary) {
    uint32_t resolvedId = kuku_resolve_display_id(display_id);
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    KukuMacCaptureOutput *evicted = nil;

    os_unfair_lock_lock(&gInitLock);
    kuku_ensure_capture_map_locked();
    if (markPrimary || gPrimaryDisplayId == 0) {
        gPrimaryDisplayId = resolvedId;
    }
    NSNumber *targetKey = @(resolvedId);
    KukuMacCaptureOutput *inst = gCapturesByDisplay[targetKey];
    if (!inst) {
        if (gCapturesByDisplay.count >= KUKU_MAX_CONCURRENT_DISPLAYS) {
            NSNumber *oldestKey = nil;
            uint64_t oldestPoll = UINT64_MAX;
            BOOL foundInactive = NO;
            for (NSNumber *k in gCapturesByDisplay) {
                KukuMacCaptureOutput *cand = gCapturesByDisplay[k];
                if (!cand) continue;
                os_unfair_lock_lock(&cand->_lock);
                BOOL act = cand->_active;
                uint64_t pollNs = cand->_lastPollNs;
                os_unfair_lock_unlock(&cand->_lock);
                if (!act && !foundInactive) {
                    foundInactive = YES;
                    oldestKey = k;
                    oldestPoll = pollNs;
                } else if ((!act) == foundInactive && pollNs <= oldestPoll) {
                    oldestKey = k;
                    oldestPoll = pollNs;
                }
            }
            if (oldestKey) {
                evicted = gCapturesByDisplay[oldestKey];
                [gCapturesByDisplay removeObjectForKey:oldestKey];
            }
        }
        inst = [[KukuMacCaptureOutput alloc] init];
        inst->_displayId = resolvedId;
        inst->_preferH264 = gDefaultPreferH264;
        inst->_preferHevc = gDefaultPreferHevc;
        inst->_desiredBitrateBps = gDefaultBitrateBps;
        inst->_desiredSpatialQuality = gDefaultSpatialQuality;
        inst->_vtSpatialQuality = gDefaultSpatialQuality;
        inst->_desiredQpMin = gDefaultQpMin;
        inst->_desiredQpMax = gDefaultQpMax;
        inst->_vtQpMin = gDefaultQpMin;
        inst->_vtQpMax = gDefaultQpMax;
        inst->_maxShortEdge = gDefaultMaxShortEdge;
        inst->_targetFps = gDefaultTargetFps;
        inst->_streamCfgFps = gDefaultTargetFps;
        inst->_fpsExplicitlySet = gDefaultFpsExplicitlySet;
        inst->_lastPollNs = nowNs;
        gCapturesByDisplay[targetKey] = inst;
    }
    os_unfair_lock_unlock(&gInitLock);

    os_unfair_lock_lock(&inst->_lock);
    inst->_lastPollNs = nowNs;
    os_unfair_lock_unlock(&inst->_lock);

    if (evicted) {
        dispatch_async(evicted->_lifecycleQueue, ^{
            kuku_teardown_capture_instance_body(evicted);
        });
    }
    return inst;
}

static KukuMacCaptureOutput * _Nullable kuku_lookup_capture_for_display(uint32_t display_id) {
    uint32_t resolvedId = display_id;
    os_unfair_lock_lock(&gInitLock);
    if (resolvedId == 0) {
        resolvedId = gPrimaryDisplayId;
    }
    KukuMacCaptureOutput *inst = (resolvedId != 0 && gCapturesByDisplay != nil)
        ? gCapturesByDisplay[@(resolvedId)]
        : nil;
    if (!inst && display_id == 0 && gCapturesByDisplay.count > 0) {
        inst = [[gCapturesByDisplay allValues] firstObject];
    }
    os_unfair_lock_unlock(&gInitLock);
    return inst;
}

static NSArray<KukuMacCaptureOutput *> *kuku_snapshot_all_captures(void) {
    os_unfair_lock_lock(&gInitLock);
    NSArray<KukuMacCaptureOutput *> *all = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
    os_unfair_lock_unlock(&gInitLock);
    return all;
}

static BOOL kuku_is_own_excluded_window_title(NSString * _Nullable title) {
    if (!title || title.length == 0) {
        return NO;
    }
    return [title isEqualToString:@"KuKuPrivacyCurtain"]
        || [title isEqualToString:@"KuKu 远程安全提示"]
        || [title rangeOfString:@"KuKu 远程安全提示"].location != NSNotFound;
}

// Fast (<30 µs), 100% passive own-PID excluded window ID collector via `CGWindowListCopyWindowInfo`.
// Never queries other apps' window names and NEVER triggers any macOS TCC consent modal!
static NSSet<NSNumber *> *kuku_collect_own_excluded_cgwindow_ids(void) {
    pid_t myPid = getpid();
    os_unfair_lock_lock(&gBlackoutLock);
    NSMutableSet<NSNumber *> *ids = gBlackoutWindowIds
        ? [gBlackoutWindowIds mutableCopy]
        : [NSMutableSet set];
    os_unfair_lock_unlock(&gBlackoutLock);

    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionAll, kCGNullWindowID);
    if (list) {
        CFIndex total = CFArrayGetCount(list);
        for (CFIndex i = 0; i < total; i++) {
            NSDictionary *w = (__bridge NSDictionary *)CFArrayGetValueAtIndex(list, i);
            if (![w isKindOfClass:[NSDictionary class]]) {
                continue;
            }
            pid_t ownerPid = [w[(__bridge id)kCGWindowOwnerPID] intValue];
            if (ownerPid != myPid) {
                continue;
            }
            NSString *title = w[(__bridge id)kCGWindowName];
            if ([title isKindOfClass:[NSString class]] && kuku_is_own_excluded_window_title(title)) {
                NSNumber *winNum = w[(__bridge id)kCGWindowNumber];
                if (winNum != nil && [winNum unsignedIntValue] > 0) {
                    [ids addObject:@([winNum unsignedIntValue])];
                }
            }
        }
        CFRelease(list);
    }
    return ids;
}

static NSArray<SCWindow *> *kuku_macos_excluded_scwindows(
    SCShareableContent *content,
    NSSet<NSNumber *> * _Nullable * _Nullable outExcludedIds
) {
    if (!content || content.windows.count == 0) {
        if (outExcludedIds) {
            *outExcludedIds = [NSSet set];
        }
        return @[];
    }
    pid_t myPid = getpid();
    NSSet<NSNumber *> *ownExcludedIds = kuku_collect_own_excluded_cgwindow_ids();

    NSMutableArray<SCWindow *> *excluded = [NSMutableArray array];
    NSMutableSet<NSNumber *> *matchedIds = [NSMutableSet set];
    for (SCWindow *w in content.windows) {
        NSNumber *widObj = @(w.windowID);
        BOOL byId = [ownExcludedIds containsObject:widObj];
        BOOL byOwnTitle = (w.owningApplication != nil
            && w.owningApplication.processID == myPid
            && kuku_is_own_excluded_window_title(w.title));
        if (byId || byOwnTitle) {
            [excluded addObject:w];
            [matchedIds addObject:widObj];
        }
    }
    if (outExcludedIds) {
        *outExcludedIds = matchedIds;
    }
    return excluded;
}

static NSSet<NSNumber *> *kuku_collect_macos12_onscreen_window_pids(void) {
    NSMutableSet<NSNumber *> *pids = [NSMutableSet set];
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    if (!list) {
        return pids;
    }
    CFIndex total = CFArrayGetCount(list);
    for (CFIndex i = 0; i < total; i++) {
        NSDictionary *w = (__bridge NSDictionary *)CFArrayGetValueAtIndex(list, i);
        if (![w isKindOfClass:[NSDictionary class]]) {
            continue;
        }
        NSNumber *layerNum = w[(__bridge id)kCGWindowLayer];
        if (layerNum != nil && [layerNum intValue] < 0) {
            continue;
        }
        pid_t ownerPid = [w[(__bridge id)kCGWindowOwnerPID] intValue];
        if (ownerPid > 0) {
            [pids addObject:@(ownerPid)];
        }
    }
    CFRelease(list);
    return pids;
}

API_AVAILABLE(macos(12.3))
static NSSet<NSNumber *> *kuku_merge_macos12_known_pids(
    SCShareableContent *content,
    NSSet<NSNumber *> * _Nullable liveOnScreenPids
) {
    NSMutableSet<NSNumber *> *merged = liveOnScreenPids
        ? [liveOnScreenPids mutableCopy]
        : [kuku_collect_macos12_onscreen_window_pids() mutableCopy];
    if (content != nil && content.applications != nil) {
        for (SCRunningApplication *app in content.applications) {
            if (app.processID > 0) {
                [merged addObject:@(app.processID)];
            }
        }
    }
    return merged;
}

API_AVAILABLE(macos(12.3))
static SCContentFilter *kuku_macos_display_filter(
    SCShareableContent *content,
    SCDisplay *display,
    NSArray<SCWindow *> * _Nullable excludedWindows
) {
    NSArray<SCWindow *> *safeExcluded = excludedWindows ?: @[];
    if (@available(macOS 13.0, *)) {
        return [[SCContentFilter alloc] initWithDisplay:display excludingWindows:safeExcluded];
    }
    // macOS 12.3–12.7 Monterey workaround (#80):
    // `initWithDisplay:excludingWindows:` (notably with `@[]` on Intel Macs) can start cleanly
    // while `replayd` delivers 0 frames. Use `includingApplications:exceptingWindows:` with the
    // live `content.applications` snapshot, filtering `exceptingWindows` to apps actually present
    // in `apps` so `SCContentFilter` never inverts an excluded window into an included one.
    NSArray<SCRunningApplication *> *apps = content ? content.applications : nil;
    if (apps != nil && apps.count > 0) {
        NSArray<SCWindow *> *exceptWins = safeExcluded;
        if (safeExcluded.count > 0) {
            NSMutableSet<NSNumber *> *appPids = [NSMutableSet setWithCapacity:apps.count];
            for (SCRunningApplication *app in apps) {
                [appPids addObject:@(app.processID)];
            }
            NSMutableArray<SCWindow *> *filtered = [NSMutableArray arrayWithCapacity:safeExcluded.count];
            for (SCWindow *w in safeExcluded) {
                if (w.owningApplication != nil && [appPids containsObject:@(w.owningApplication.processID)]) {
                    [filtered addObject:w];
                }
            }
            exceptWins = filtered;
        }
        return [[SCContentFilter alloc] initWithDisplay:display
                                  includingApplications:apps
                                       exceptingWindows:exceptWins];
    }
    return [[SCContentFilter alloc] initWithDisplay:display excludingWindows:safeExcluded];
}

// 100% passive, zero-popup Screen Recording grant check via WindowServer metadata.
// IMPORTANT: Never call `SCShareableContent` or `CGRequestScreenCaptureAccess` in any preflight
// or polling path — `SCShareableContent` triggers a repeating macOS system consent modal whenever
// the process is unauthorized or its ad-hoc CDHash changed!
static int kuku_silent_window_list_has_screen_capture(void) {
    pid_t myPid = getpid();
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID);
    if (!list) {
        return 0;
    }
    int granted = 0;
    CFIndex total = CFArrayGetCount(list);
    for (CFIndex i = 0; i < total; i++) {
        NSDictionary *w = (__bridge NSDictionary *)CFArrayGetValueAtIndex(list, i);
        if (![w isKindOfClass:[NSDictionary class]]) {
            continue;
        }
        int layer = [w[(__bridge id)kCGWindowLayer] intValue];
        if (layer != 0) {
            continue;
        }
        pid_t ownerPid = [w[(__bridge id)kCGWindowOwnerPID] intValue];
        if (ownerPid <= 0 || ownerPid == myPid) {
            continue;
        }
        NSString *owner = w[(__bridge id)kCGWindowOwnerName];
        if ([owner isEqualToString:@"Window Server"] || [owner isEqualToString:@"WindowManager"]) {
            continue;
        }
        NSNumber *sharing = w[(__bridge id)kCGWindowSharingState];
        NSString *name = w[(__bridge id)kCGWindowName];
        if ((sharing != nil && [sharing intValue] != kCGWindowSharingNone)
            || (name != nil && name.length > 0)) {
            granted = 1;
            break;
        }
    }
    CFRelease(list);
    return granted;
}

int kuku_macos_query_session_lock_state(int *out_logged_in, int *out_screen_locked);

int kuku_macos_preflight_screen_capture(void) {
    @autoreleasepool {
        if (!gLegacyDefaultsCleaned) {
            gLegacyDefaultsCleaned = 1;
            [[NSUserDefaults standardUserDefaults] removeObjectForKey:@"kuku.screenCapturePromptedOnce"];
        }
        if (gScreenCaptureConfirmed) {
            return 1;
        }
        if (CGPreflightScreenCaptureAccess()) {
            gScreenCaptureConfirmed = 1;
            return 1;
        }
        if (geteuid() == 0) {
            int loggedIn = 1;
            int locked = 0;
            kuku_macos_query_session_lock_state(&loggedIn, &locked);
            if (!loggedIn) {
                // Root LoginWindow agent runs before any Aqua user TCC session is mounted.
                return 1;
            }
        }
        if (kuku_silent_window_list_has_screen_capture()) {
            gScreenCaptureConfirmed = 1;
            return 1;
        }
        return 0;
    }
}

int kuku_macos_probe_screen_capture_live(void) {
    @autoreleasepool {
        return kuku_macos_preflight_screen_capture();
    }
}

void kuku_macos_reset_permission_probe_state(void) {
    @autoreleasepool {
        os_unfair_lock_lock(&gPermProbeLock);
        gScreenCaptureConfirmed = 0;
        gScreenCaptureRequested = 0;
        gLastA11yPromptAt = 0.0;
        os_unfair_lock_unlock(&gPermProbeLock);
        atomic_store_explicit(&g_audio_tcc_denied_until_ns, 0, memory_order_release);
    }
}

int kuku_macos_copy_bundle_identifier(char *buf, size_t cap) {
    if (!buf || cap == 0) {
        return 0;
    }
    buf[0] = '\0';
    @autoreleasepool {
        NSString *bid = [[NSBundle mainBundle] bundleIdentifier];
        if (!bid || bid.length == 0) {
            return 0;
        }
        const char *utf8 = [bid UTF8String];
        if (!utf8 || utf8[0] == '\0') {
            return 0;
        }
        size_t len = strlen(utf8);
        if (len >= cap) {
            return 0;
        }
        memcpy(buf, utf8, len + 1);
        return (int)len;
    }
}

int kuku_macos_request_screen_capture(void) {
    @autoreleasepool {
        atomic_store_explicit(&g_audio_tcc_denied_until_ns, 0, memory_order_release);
        if (kuku_macos_preflight_screen_capture()) {
            return 1;
        }
        // Call `CGRequestScreenCaptureAccess()` at most ONCE per process lifetime so clicking the
        // permission button never queues multiple system dialogs.
        os_unfair_lock_lock(&gPermProbeLock);
        int alreadyRequested = gScreenCaptureRequested;
        gScreenCaptureRequested = 1;
        os_unfair_lock_unlock(&gPermProbeLock);
        if (!alreadyRequested) {
            if (CGRequestScreenCaptureAccess()) {
                gScreenCaptureConfirmed = 1;
                return 1;
            }
        }
        return kuku_macos_preflight_screen_capture();
    }
}

int kuku_macos_is_accessibility_trusted(void) {
    @autoreleasepool {
        if (geteuid() == 0) {
            int loggedIn = 1;
            int locked = 0;
            kuku_macos_query_session_lock_state(&loggedIn, &locked);
            if (!loggedIn) {
                return 1;
            }
        }
        return AXIsProcessTrusted() ? 1 : 0;
    }
}

int kuku_macos_prompt_accessibility(void) {
    @autoreleasepool {
        if (kuku_macos_is_accessibility_trusted()) {
            return 1;
        }
        CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
        os_unfair_lock_lock(&gPermProbeLock);
        if ((now - gLastA11yPromptAt) < 10.0) {
            os_unfair_lock_unlock(&gPermProbeLock);
            return 0;
        }
        gLastA11yPromptAt = now;
        os_unfair_lock_unlock(&gPermProbeLock);
        NSDictionary *opts = @{(__bridge id)kAXTrustedCheckOptionPrompt : @YES};
        return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)opts) ? 1 : 0;
    }
}

static void kuku_schedule_cached_idr(KukuMacCaptureOutput *cap, uint64_t minIdrAgeNs) {
    if (!cap || !cap->_sampleQueue) {
        return;
    }
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    os_unfair_lock_lock(&cap->_lock);
    cap->_forceKeyframe = YES;
    cap->_idleSettleLeft = 2;
    BOOL hasFreshIdr = (minIdrAgeNs > 0
        && cap->_h264Count > 0
        && cap->_lastIdrEmitNs > 0
        && (nowNs - cap->_lastIdrEmitNs) < minIdrAgeNs
        && cap->_lastIdrIsHevc == cap->_preferHevc);
    BOOL shouldDispatch = (!hasFreshIdr
        && cap->_active
        && cap->_preferH264
        && cap->_lastPixelBuf != NULL
        && !cap->_idrDispatchPending);
    CVPixelBufferRef cachedPb = shouldDispatch ? CVPixelBufferRetain(cap->_lastPixelBuf) : NULL;
    if (cachedPb) {
        cap->_idrDispatchPending = YES;
    }
    os_unfair_lock_unlock(&cap->_lock);

    if (!cachedPb) {
        return;
    }

    // Instant Static-Desktop IDR Recovery: when macOS screen has 0 dirty rects, `SCStream` emits
    // `SCFrameStatusIdle` (`imageBuf == NULL`) or pauses callbacks altogether; immediately feeding
    // the retained `_lastPixelBuf` on serial `_sampleQueue` emits a fresh IDR in <2ms!
    dispatch_async(cap->_sampleQueue, ^{
        uint64_t checkNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        os_unfair_lock_lock(&cap->_lock);
        cap->_idrDispatchPending = NO;
        BOOL stillActive = cap->_active && cap->_preferH264;
        BOOL alreadyFresh = (minIdrAgeNs > 0
            && cap->_h264Count > 0
            && cap->_lastIdrEmitNs > 0
            && (checkNs - cap->_lastIdrEmitNs) < minIdrAgeNs
            && cap->_lastIdrIsHevc == cap->_preferHevc);
        BOOL wantHevc = cap->_preferHevc;
        uint32_t desiredBps = cap->_desiredBitrateBps;
        uint32_t targetFps = cap->_targetFps >= 10 ? cap->_targetFps : 60;
        if (stillActive && !alreadyFresh) {
            cap->_forceKeyframe = NO;
        }
        os_unfair_lock_unlock(&cap->_lock);

        if (stillActive && !alreadyFresh) {
            [cap enqueueEncodePixelBuffer:cachedPb forceKey:YES wantHevc:wantHevc targetFps:targetFps desiredBps:desiredBps];
        }
        CVPixelBufferRelease(cachedPb);
    });
}

static void kuku_maybe_refresh_excluded_windows_for_cap(KukuMacCaptureOutput *cap) {
    if (!cap) {
        return;
    }
    if (@available(macOS 12.3, *)) {
    } else {
        return;
    }
    BOOL isMacos12Workaround = kuku_is_macos12_sck_workaround_active();
    uint64_t curExclGen = atomic_load_explicit(&gExclusionGen, memory_order_acquire);
    uint64_t curAppGen = isMacos12Workaround
        ? atomic_load_explicit(&gMacos12AppSnapshotGen, memory_order_acquire)
        : 0;
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    os_unfair_lock_lock(&cap->_lock);
    if (!cap->_active
        || cap->_stream == nil
        || cap->_filterRefreshPending
        || (cap->_exclusionBackoffUntilNs != 0 && nowNs < cap->_exclusionBackoffUntilNs)) {
        os_unfair_lock_unlock(&cap->_lock);
        return;
    }
    BOOL exclGenDirty = (cap->_checkedExclusionGen != curExclGen);
    BOOL appGenDirty = isMacos12Workaround && (cap->_checkedMacos12AppGen != curAppGen);
    BOOL needPidScan = isMacos12Workaround
        && !exclGenDirty
        && !appGenDirty
        && (cap->_lastMacos12PidScanNs == 0
            || nowNs < cap->_lastMacos12PidScanNs
            || (nowNs - cap->_lastMacos12PidScanNs) >= KUKU_MACOS12_PID_SCAN_INTERVAL_NS);
    if (!exclGenDirty && !appGenDirty && !needPidScan) {
        os_unfair_lock_unlock(&cap->_lock);
        return;
    }
    if (needPidScan) {
        cap->_lastMacos12PidScanNs = nowNs;
    }
    NSSet<NSNumber *> *knownExcluded = cap->_excludedWindowIds;
    NSSet<NSNumber *> *knownPids = isMacos12Workaround ? cap->_macos12KnownOnScreenPids : nil;
    os_unfair_lock_unlock(&cap->_lock);

    NSSet<NSNumber *> *liveOwnExcluded = nil;
    BOOL needExclRefresh = NO;
    if (exclGenDirty) {
        liveOwnExcluded = kuku_collect_own_excluded_cgwindow_ids();
        needExclRefresh = (liveOwnExcluded.count > 0
            && (knownExcluded == nil || ![liveOwnExcluded isSubsetOfSet:knownExcluded]));
    }
    NSSet<NSNumber *> *liveOnScreenPidsSnap = nil;
    BOOL needAppRefresh = appGenDirty;
    if (isMacos12Workaround && !needExclRefresh && !needAppRefresh && needPidScan) {
        liveOnScreenPidsSnap = kuku_collect_macos12_onscreen_window_pids();
        if (liveOnScreenPidsSnap.count > 0
            && (knownPids == nil || ![liveOnScreenPidsSnap isSubsetOfSet:knownPids])) {
            needAppRefresh = YES;
        }
    }
    if (!needExclRefresh && !needAppRefresh) {
        if (exclGenDirty) {
            os_unfair_lock_lock(&cap->_lock);
            cap->_checkedExclusionGen = curExclGen;
            cap->_exclusionFailStreak = 0;
            cap->_exclusionBackoffUntilNs = 0;
            os_unfair_lock_unlock(&cap->_lock);
        }
        return;
    }
    if (!kuku_macos_preflight_screen_capture()) {
        return;
    }
    if (!liveOwnExcluded) {
        liveOwnExcluded = kuku_collect_own_excluded_cgwindow_ids();
    }
    if (isMacos12Workaround && !liveOnScreenPidsSnap) {
        liveOnScreenPidsSnap = kuku_collect_macos12_onscreen_window_pids();
    }

    os_unfair_lock_lock(&cap->_lock);
    if (!cap->_active || cap->_stream == nil || cap->_filterRefreshPending) {
        os_unfair_lock_unlock(&cap->_lock);
        return;
    }
    cap->_filterRefreshPending = YES;
    SCStream *activeStream = cap->_stream;
    uint32_t activeDisplayId = cap->_displayId;
    uint64_t expectedStreamGen = cap->_streamGen;
    BOOL useNv12 = cap->_preferH264;
    uint32_t curW = 0;
    uint32_t curH = 0;
    if (cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
        kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, cap->_preferHevc, &curW, &curH);
    } else {
        curW = cap->_vtWidth > 0 ? cap->_vtWidth : cap->_width;
        curH = cap->_vtHeight > 0 ? cap->_vtHeight : cap->_height;
    }
    uint32_t curFps = cap->_streamCfgFps >= cap->_targetFps ? cap->_streamCfgFps : cap->_targetFps;
    if (curFps < 10) curFps = 10;
    os_unfair_lock_unlock(&cap->_lock);

    [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                               onScreenWindowsOnly:NO
                                                 completionHandler:^(SCShareableContent * _Nullable content, NSError * _Nullable error) {
        @autoreleasepool {
            if (error || !content || content.displays.count == 0) {
                uint64_t errNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                os_unfair_lock_lock(&cap->_lock);
                if (cap->_streamGen == expectedStreamGen && cap->_stream == activeStream) {
                    cap->_filterRefreshPending = NO;
                    uint32_t streak = cap->_exclusionFailStreak < 5 ? (cap->_exclusionFailStreak + 1) : 6;
                    cap->_exclusionFailStreak = streak;
                    cap->_exclusionBackoffUntilNs = errNs + (KUKU_EXCLUSION_BACKOFF_BASE_NS << (streak - 1));
                }
                os_unfair_lock_unlock(&cap->_lock);
                return;
            }
            SCDisplay *target = nil;
            for (SCDisplay *d in content.displays) {
                if (d.displayID == activeDisplayId) {
                    target = d;
                    break;
                }
            }
            if (!target) {
                target = content.displays.firstObject;
            }
            if (!target) {
                uint64_t errNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                os_unfair_lock_lock(&cap->_lock);
                if (cap->_streamGen == expectedStreamGen && cap->_stream == activeStream) {
                    cap->_filterRefreshPending = NO;
                    uint32_t streak = cap->_exclusionFailStreak < 5 ? (cap->_exclusionFailStreak + 1) : 6;
                    cap->_exclusionFailStreak = streak;
                    cap->_exclusionBackoffUntilNs = errNs + (KUKU_EXCLUSION_BACKOFF_BASE_NS << (streak - 1));
                }
                os_unfair_lock_unlock(&cap->_lock);
                return;
            }
            NSSet<NSNumber *> *matchedIds = nil;
            NSArray<SCWindow *> *excludedWins = kuku_macos_excluded_scwindows(content, &matchedIds);
            NSSet<NSNumber *> *mergedKnown = matchedIds
                ? [matchedIds setByAddingObjectsFromSet:liveOwnExcluded]
                : liveOwnExcluded;
            NSSet<NSNumber *> *knownPidsSnap = isMacos12Workaround
                ? kuku_merge_macos12_known_pids(content, liveOnScreenPidsSnap)
                : nil;
            SCContentFilter *newFilter = kuku_macos_display_filter(content, target, excludedWins);
            [activeStream updateContentFilter:newFilter completionHandler:^(NSError * _Nullable updErr) {
                @autoreleasepool {
                    BOOL sameStream = NO;
                    uint64_t doneNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                    os_unfair_lock_lock(&cap->_lock);
                    if (cap->_streamGen == expectedStreamGen && cap->_stream == activeStream) {
                        cap->_filterRefreshPending = NO;
                        if (updErr) {
                            uint32_t streak = cap->_exclusionFailStreak < 5 ? (cap->_exclusionFailStreak + 1) : 6;
                            cap->_exclusionFailStreak = streak;
                            cap->_exclusionBackoffUntilNs = doneNs + (KUKU_EXCLUSION_BACKOFF_BASE_NS << (streak - 1));
                        } else if (cap->_active) {
                            cap->_activeFilter = newFilter;
                            cap->_excludedWindowIds = mergedKnown;
                            cap->_checkedExclusionGen = curExclGen;
                            if (isMacos12Workaround) {
                                cap->_checkedMacos12AppGen = curAppGen;
                                cap->_lastMacos12PidScanNs = doneNs;
                                cap->_macos12KnownOnScreenPids = knownPidsSnap;
                            }
                            cap->_exclusionFailStreak = 0;
                            cap->_exclusionBackoffUntilNs = 0;
                            cap->_forceKeyframe = YES;
                            cap->_idleSettleLeft = 2;
                            sameStream = YES;
                        }
                    }
                    os_unfair_lock_unlock(&cap->_lock);

                    if (sameStream && curW >= 240 && curH >= 240 && kuku_macos_at_least(14)) {
                        BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                        SCStreamConfiguration *shotCfg = kuku_build_scstream_config(curW, curH, curFps, showCursor, useNv12);
                        kuku_capture_single_shot_if_available(newFilter, shotCfg, ^(CMSampleBufferRef _Nullable sample, NSError * _Nullable shotErr) {
                            @autoreleasepool {
                                if (!shotErr && sample != NULL) {
                                    CFRetain(sample);
                                    dispatch_async(cap->_sampleQueue, ^{
                                        os_unfair_lock_lock(&cap->_lock);
                                        BOOL stillSame = (cap->_active && cap->_streamGen == expectedStreamGen && cap->_stream == activeStream);
                                        if (stillSame) {
                                            cap->_forceKeyframe = YES;
                                        }
                                        os_unfair_lock_unlock(&cap->_lock);
                                        if (stillSame) {
                                            [cap ingestScreenSampleBuffer:sample fromStream:activeStream];
                                        }
                                        CFRelease(sample);
                                    });
                                } else {
                                    kuku_schedule_cached_idr(cap, 0);
                                }
                            }
                        });
                    } else if (sameStream) {
                        kuku_schedule_cached_idr(cap, 0);
                    }
                }
            }];
        }
    }];
}

// ============================================================================
// SkyLight CGS Live Display-Mode Bridge (bypasses stale per-process CG cache)
// ============================================================================

typedef struct {
    uint32_t modeNumber;
    uint32_t flags;
    uint32_t width;
    uint32_t height;
    uint32_t depth;
    uint8_t unknown[170];
    uint16_t freq;
    uint8_t more[16];
    float density;
} KukuCGSDisplayMode;

_Static_assert(sizeof(KukuCGSDisplayMode) == 212, "KukuCGSDisplayMode must be 212 bytes");

typedef struct {
    int32_t mode_number;
    uint32_t width;
    uint32_t height;
    uint32_t pixel_width;
    uint32_t pixel_height;
    uint32_t refresh_rate_milli;
    uint32_t io_flags;
} KukuMacDisplayModeInfo;

typedef int (*KukuCGSGetNumberOfDisplayModesFn)(CGDirectDisplayID, int *);
typedef int (*KukuCGSGetDisplayModeDescFn)(CGDirectDisplayID, int, KukuCGSDisplayMode *, int);
typedef int (*KukuCGSGetCurrentDisplayModeFn)(CGDirectDisplayID, int *);
typedef int (*KukuCGSConfigureDisplayModeFn)(CGDisplayConfigRef, CGDirectDisplayID, int);

typedef struct {
    KukuCGSGetNumberOfDisplayModesFn get_num;
    KukuCGSGetDisplayModeDescFn get_desc;
    KukuCGSGetCurrentDisplayModeFn get_cur;
    KukuCGSConfigureDisplayModeFn cfg_mode;
} KukuCGSSyms;

static const KukuCGSSyms *kuku_cgs_syms(void) {
    static KukuCGSSyms syms = { NULL, NULL, NULL, NULL };
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        void *sl = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_LAZY);
        void *src = sl ? sl : RTLD_DEFAULT;
        syms.get_num = (KukuCGSGetNumberOfDisplayModesFn)dlsym(src, "CGSGetNumberOfDisplayModes");
        if (!syms.get_num && sl) syms.get_num = (KukuCGSGetNumberOfDisplayModesFn)dlsym(RTLD_DEFAULT, "CGSGetNumberOfDisplayModes");
        syms.get_desc = (KukuCGSGetDisplayModeDescFn)dlsym(src, "CGSGetDisplayModeDescriptionOfLength");
        if (!syms.get_desc && sl) syms.get_desc = (KukuCGSGetDisplayModeDescFn)dlsym(RTLD_DEFAULT, "CGSGetDisplayModeDescriptionOfLength");
        syms.get_cur = (KukuCGSGetCurrentDisplayModeFn)dlsym(src, "CGSGetCurrentDisplayMode");
        if (!syms.get_cur && sl) syms.get_cur = (KukuCGSGetCurrentDisplayModeFn)dlsym(RTLD_DEFAULT, "CGSGetCurrentDisplayMode");
        syms.cfg_mode = (KukuCGSConfigureDisplayModeFn)dlsym(src, "CGSConfigureDisplayMode");
        if (!syms.cfg_mode && sl) syms.cfg_mode = (KukuCGSConfigureDisplayModeFn)dlsym(RTLD_DEFAULT, "CGSConfigureDisplayMode");
    });
    return &syms;
}

static BOOL kuku_cgs_mode_to_info(const KukuCGSDisplayMode *m, KukuMacDisplayModeInfo *out) {
    if (!m || !out || m->width == 0 || m->height == 0) {
        return NO;
    }
    double scale = (m->density > 1.25f && m->density <= 4.0f) ? (double)m->density : 1.0;
    uint32_t pxW = (uint32_t)llround((double)m->width * scale);
    uint32_t pxH = (uint32_t)llround((double)m->height * scale);
    if (pxW < m->width) pxW = m->width;
    if (pxH < m->height) pxH = m->height;
    out->mode_number = (int32_t)m->modeNumber;
    out->width = m->width;
    out->height = m->height;
    out->pixel_width = pxW;
    out->pixel_height = pxH;
    out->refresh_rate_milli = (m->freq >= 10 && m->freq <= 480) ? ((uint32_t)m->freq * 1000u) : 60000u;
    out->io_flags = m->flags;
    return YES;
}

static BOOL kuku_cgs_mode_is_usable(const KukuCGSDisplayMode *m) {
    return (m != NULL
        && m->width > 0
        && m->height > 0
        && m->depth >= 4
        && (m->flags & 0x1u) != 0
        && (m->flags & 0x40000000u) == 0);
}

int kuku_macos_cgs_get_current_display_mode(uint32_t display_id, KukuMacDisplayModeInfo *out_info) {
    if (display_id == 0 || !out_info) return -1;
    const KukuCGSSyms *s = kuku_cgs_syms();
    if (!s->get_cur || !s->get_desc) return -2;
    int cur = -1;
    if (s->get_cur(display_id, &cur) != 0 || cur < 0) return -3;
    KukuCGSDisplayMode desc;
    memset(&desc, 0, sizeof(desc));
    if (s->get_desc(display_id, cur, &desc, (int)sizeof(desc)) != 0) return -4;
    if (!kuku_cgs_mode_to_info(&desc, out_info)) return -5;
    return 0;
}

int kuku_macos_cgs_list_display_modes(uint32_t display_id, KukuMacDisplayModeInfo *out_modes, int max_modes) {
    if (display_id == 0 || !out_modes || max_modes <= 0) return -1;
    const KukuCGSSyms *s = kuku_cgs_syms();
    if (!s->get_num || !s->get_desc) return -2;
    int n = 0;
    if (s->get_num(display_id, &n) != 0 || n <= 0) return -3;
    int written = 0;
    for (int i = 0; i < n && written < max_modes; i++) {
        KukuCGSDisplayMode desc;
        memset(&desc, 0, sizeof(desc));
        if (s->get_desc(display_id, i, &desc, (int)sizeof(desc)) != 0) {
            continue;
        }
        if (!kuku_cgs_mode_is_usable(&desc)) {
            continue;
        }
        if (kuku_cgs_mode_to_info(&desc, &out_modes[written])) {
            written++;
        }
    }
    return written;
}

int kuku_macos_cgs_set_display_mode(uint32_t display_id, int32_t mode_number, uint32_t configure_option) {
    if (display_id == 0 || mode_number < 0) return -1;
    const KukuCGSSyms *s = kuku_cgs_syms();
    if (!s->cfg_mode) return -2;
    CGDisplayConfigRef cfg = NULL;
    CGError beginRc = CGBeginDisplayConfiguration(&cfg);
    if (beginRc != kCGErrorSuccess || !cfg) {
        return (int)beginRc;
    }
    int cfgRc = s->cfg_mode(cfg, display_id, (int)mode_number);
    if (cfgRc != 0) {
        CGCancelDisplayConfiguration(cfg);
        return cfgRc;
    }
    CGError doneRc = CGCompleteDisplayConfiguration(cfg, (CGConfigureOption)configure_option);
    return (int)doneRc;
}

static void kuku_normalize_rotated_pixel_dims(uint32_t srcW, uint32_t srcH, size_t *pxW, size_t *pxH) {
    if (!pxW || !pxH || srcW == 0 || srcH == 0 || *pxW == 0 || *pxH == 0) {
        return;
    }
    if (srcW != srcH && *pxW != *pxH && (srcW < srcH) != (*pxW < *pxH)) {
        size_t tmp = *pxW;
        *pxW = *pxH;
        *pxH = tmp;
    }
}

static void kuku_resolve_display_pixel_dims(
    uint32_t display_id,
    uint32_t logicalW,
    uint32_t logicalH,
    uint32_t *outW,
    uint32_t *outH
) {
    uint32_t resW = logicalW;
    uint32_t resH = logicalH;
    CGDisplayModeRef dmode = CGDisplayCopyDisplayMode(display_id);
    if (dmode != NULL) {
        size_t pxW = CGDisplayModeGetPixelWidth(dmode);
        size_t pxH = CGDisplayModeGetPixelHeight(dmode);
        CGDisplayModeRelease(dmode);
        kuku_normalize_rotated_pixel_dims(logicalW, logicalH, &pxW, &pxH);
        if (pxW >= (size_t)logicalW && pxH >= (size_t)logicalH && pxW <= 16384 && pxH <= 16384) {
            resW = (uint32_t)pxW;
            resH = (uint32_t)pxH;
        }
    } else {
        KukuMacDisplayModeInfo cgsInfo;
        if (kuku_macos_cgs_get_current_display_mode(display_id, &cgsInfo) == 0) {
            size_t pxW = cgsInfo.pixel_width;
            size_t pxH = cgsInfo.pixel_height;
            kuku_normalize_rotated_pixel_dims(logicalW, logicalH, &pxW, &pxH);
            if (pxW >= (size_t)logicalW && pxH >= (size_t)logicalH && pxW <= 16384 && pxH <= 16384) {
                resW = (uint32_t)pxW;
                resH = (uint32_t)pxH;
            }
        }
    }
    if (outW) *outW = resW;
    if (outH) *outH = resH;
}

void kuku_macos_capture_notify_display_resized(uint32_t display_id);

int kuku_macos_capture_start_ex(uint32_t display_id, uint32_t max_w, uint32_t max_h, uint32_t fps, int mark_primary) {
    @autoreleasepool {
    (void)max_w;
    (void)max_h;
    // Hard gate: never invoke `SCShareableContent` unless Screen Recording is confirmed granted,
    // preventing repeated system modal popups if permissions were revoked or binary signature changed.
    if (!kuku_macos_preflight_screen_capture()) {
        return -4;
    }
    uint64_t nowCooldownNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    if (nowCooldownNs < atomic_load_explicit(&g_user_stopped_until_ns, memory_order_acquire)) {
        return -7;
    }
    kuku_ensure_exclusion_window_observers();
    kuku_ensure_macos12_app_observers();

    uint32_t resolvedId = kuku_resolve_display_id(display_id);
    KukuMacCaptureOutput *cap = kuku_get_or_create_capture_for_display(resolvedId, mark_primary != 0);
    __block int finalCode = -2;

    dispatch_sync(cap->_lifecycleQueue, ^{
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        os_unfair_lock_lock(&cap->_lock);
        cap->_lastPollNs = nowNs;
        BOOL hasActiveHandle = (cap->_active
            && (cap->_stream != nil || cap->_legacyCgStream != NULL || cap->_legacyFallbackTimer != nil));
        BOOL stalledZeroFrame = (cap->_lastPixelBuf == NULL && cap->_h264Seq == 0);
        uint32_t curSrcW = cap->_srcDisplayW;
        uint32_t curSrcH = cap->_srcDisplayH;
        BOOL hasSckStream = (cap->_stream != nil);
        os_unfair_lock_unlock(&cap->_lock);
        BOOL displayAwake = (CGDisplayIsAsleep(resolvedId) == 0);
        BOOL backingSizeChanged = NO;
        if (hasActiveHandle && curSrcW >= 240 && curSrcH >= 240) {
            CGRect liveBounds = CGDisplayBounds(resolvedId);
            uint32_t logW = liveBounds.size.width >= 64.0 ? (uint32_t)llround(liveBounds.size.width) : 0;
            uint32_t logH = liveBounds.size.height >= 64.0 ? (uint32_t)llround(liveBounds.size.height) : 0;
            if (logW >= 240 && logH >= 240) {
                uint32_t targetPxW = logW;
                uint32_t targetPxH = logH;
                kuku_resolve_display_pixel_dims(resolvedId, logW, logH, &targetPxW, &targetPxH);
                if (targetPxW != curSrcW || targetPxH != curSrcH) {
                    backingSizeChanged = YES;
                }
            }
        }
        BOOL alreadySame = hasActiveHandle
            && !(stalledZeroFrame && displayAwake)
            && (!backingSizeChanged || hasSckStream);
        if (alreadySame) {
            kuku_ensure_dedicated_audio_started_async(resolvedId);
            if (backingSizeChanged) {
                kuku_macos_capture_notify_display_resized(resolvedId);
            } else {
                kuku_maybe_refresh_excluded_windows_for_cap(cap);
                // Instant 0ms display switch / secondary viewer attach: emit an immediate IDR keyframe
                // from the already-warm `SCStream` & `VTCompressionSession` without tearing down anything!
                kuku_schedule_cached_idr(cap, 15000000ULL);
            }
            finalCode = 0;
            return;
        }

        // Only back off briefly if the PREVIOUS start attempt actually failed (never throttle normal
        // `stop_capture()` -> `ensure_capture_started()` reconnects!).
        CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
        os_unfair_lock_lock(&gPermProbeLock);
        if (gLastSckStartFailAt > 0.0 && (now - gLastSckStartFailAt) < 0.75) {
            os_unfair_lock_unlock(&gPermProbeLock);
            finalCode = -5;
            return;
        }
        os_unfair_lock_unlock(&gPermProbeLock);

        // Tear down any stale stream on THIS display's slot cleanly with generation fencing
        uint64_t stopEpoch = atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire);
        SCStream *oldStream = nil;
        void *oldLegacyStream = NULL;
        dispatch_source_t oldFallbackTimer = nil;
        CVPixelBufferRef oldPb = NULL;
        dispatch_semaphore_t staleSem = nil;
        os_unfair_lock_lock(&cap->_lock);
        uint64_t myGen = ++cap->_streamGen;
        oldStream = cap->_stream;
        oldLegacyStream = cap->_legacyCgStream;
        oldFallbackTimer = cap->_legacyFallbackTimer;
        oldPb = cap->_lastPixelBuf;
        staleSem = cap->_firstFrameSem;
        cap->_lastPixelBuf = NULL;
        cap->_stream = nil;
        cap->_activeFilter = nil;
        cap->_legacyCgStream = NULL;
        cap->_legacyFallbackTimer = nil;
        cap->_excludedWindowIds = nil;
        cap->_checkedMacos12AppGen = 0;
        cap->_lastMacos12PidScanNs = 0;
        cap->_macos12KnownOnScreenPids = nil;
        cap->_filterRefreshPending = NO;
        cap->_firstFrameSem = nil;
        cap->_active = NO;
        cap->_configuredOutW = 0;
        cap->_configuredOutH = 0;
        cap->_forceKeyframe = YES;
        cap->_awaitingKeyframe = NO;
        cap->_idrDispatchPending = NO;
        cap->_lastOverflowIdrNs = 0;
        cap->_highestTakenSeq = 0;
        cap->_idleSettleLeft = 2;
        cap->_lastCursorPt = CGPointMake(-99999.0, -99999.0);
        cap->_lastCursorSeed = -1;
        [cap clearH264RingLocked];
        os_unfair_lock_unlock(&cap->_lock);
        if (staleSem) {
            dispatch_semaphore_signal(staleSem);
        }
        if (oldPb) {
            CVPixelBufferRelease(oldPb);
        }
        if (oldStream) {
            if (@available(macOS 12.3, *)) {
                NSError *rmErr = nil;
                [oldStream removeStreamOutput:cap type:SCStreamOutputTypeScreen error:&rmErr];
                (void)rmErr;
                dispatch_semaphore_t stopSem = dispatch_semaphore_create(0);
                [oldStream stopCaptureWithCompletionHandler:^(NSError * _Nullable err) {
                    (void)err;
                    dispatch_semaphore_signal(stopSem);
                }];
                dispatch_semaphore_wait(stopSem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(500 * NSEC_PER_MSEC)));
            }
        }
        kuku_stop_legacy_cgstream(oldLegacyStream, oldFallbackTimer);
        if (cap->_sampleQueue) {
            dispatch_sync(cap->_sampleQueue, ^{});
        }
        [cap teardownVtSession];

        if (@available(macOS 12.3, *)) {
            __block int resultCode = -2;
            __block SCStream *startedStream = nil;
            __block SCContentFilter *startedFilter = nil;
            __block SCStreamConfiguration *startedCfg = nil;
            dispatch_semaphore_t firstFrameSem = dispatch_semaphore_create(0);
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);

            // Query `onScreenWindowsOnly:NO` so borderless `NSWindowSharingNone` / staged `alpha=0`
            // privacy blackout curtains (`KuKuPrivacyCurtain`) and `"KuKu 远程安全提示"` banners are
            // ALWAYS returned in `content.windows` and excluded from `SCContentFilter` right from frame 0!
            BOOL isMacos12Workaround = kuku_is_macos12_sck_workaround_active();
            uint64_t appGenSnap = isMacos12Workaround
                ? atomic_load_explicit(&gMacos12AppSnapshotGen, memory_order_acquire)
                : 0;
            NSSet<NSNumber *> *liveOnScreenPidsSnap = isMacos12Workaround
                ? kuku_collect_macos12_onscreen_window_pids()
                : nil;
            [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                       onScreenWindowsOnly:NO
                                                         completionHandler:^(SCShareableContent * _Nullable content, NSError * _Nullable error) {
                @autoreleasepool {
                if (error || !content || content.displays.count == 0) {
                    if (kuku_is_sck_permission_denied_error(error)) {
                        gScreenCaptureConfirmed = 0;
                        resultCode = -4;
                    } else {
                        resultCode = -3;
                    }
                    dispatch_semaphore_signal(sem);
                    return;
                }
                BOOL staleBeforeAlloc = NO;
                os_unfair_lock_lock(&cap->_lock);
                staleBeforeAlloc = (cap->_streamGen != myGen
                    || atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire) != stopEpoch);
                os_unfair_lock_unlock(&cap->_lock);
                if (staleBeforeAlloc) {
                    resultCode = -5;
                    dispatch_semaphore_signal(sem);
                    return;
                }
                SCDisplay *target = nil;
                for (SCDisplay *d in content.displays) {
                    if (d.displayID == resolvedId) {
                        target = d;
                        break;
                    }
                }
                if (!target) {
                    target = content.displays.firstObject;
                }

                uint32_t srcW = (uint32_t)target.width;
                uint32_t srcH = (uint32_t)target.height;
                // Query native Retina backing pixel dimensions (`2x` HiDPI) so 1280x800 / 1440x900 / 1512x982
                // Retina displays stream razor-sharp 1920x1200+ pixels instead of blurry 1x logical points.
                kuku_resolve_display_pixel_dims(target.displayID, srcW, srcH, &srcW, &srcH);
                if (srcW == 0) srcW = 1280;
                if (srcH == 0) srcH = 720;

                os_unfair_lock_lock(&cap->_lock);
                uint32_t activeShortCap = cap->_maxShortEdge;
                BOOL preferHevc = cap->_preferHevc;
                BOOL useNv12 = cap->_preferH264;
                uint32_t preconfiguredFps = cap->_fpsExplicitlySet ? cap->_targetFps : 0;
                os_unfair_lock_unlock(&cap->_lock);

                uint32_t outW = srcW;
                uint32_t outH = srcH;
                kuku_compute_scstream_dims(srcW, srcH, activeShortCap, preferHevc, &outW, &outH);

                uint32_t clampedFps = preconfiguredFps >= 10 ? preconfiguredFps : fps;
                if (clampedFps < 10) clampedFps = 10;
                if (clampedFps > 144) clampedFps = 144;

                uint64_t exclGenSnap = atomic_load_explicit(&gExclusionGen, memory_order_acquire);
                NSSet<NSNumber *> *matchedExcludedIds = nil;
                NSArray<SCWindow *> *excludedWins = kuku_macos_excluded_scwindows(content, &matchedExcludedIds);
                NSSet<NSNumber *> *knownPidsSnap = isMacos12Workaround
                    ? kuku_merge_macos12_known_pids(content, liveOnScreenPidsSnap)
                    : nil;
                SCContentFilter *filter = kuku_macos_display_filter(content, target, excludedWins);
                BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                SCStreamConfiguration *cfg = kuku_build_scstream_config(outW, outH, clampedFps, showCursor, useNv12);

                SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:cap];
                NSError *addErr = nil;
                if (![stream addStreamOutput:cap type:SCStreamOutputTypeScreen sampleHandlerQueue:cap->_sampleQueue error:&addErr]) {
                    if (kuku_is_sck_permission_denied_error(addErr)) {
                        gScreenCaptureConfirmed = 0;
                    }
                    resultCode = -4;
                    dispatch_semaphore_signal(sem);
                    return;
                }

                // Pre-arm stream state BEFORE `startCaptureWithCompletionHandler:` so if `SCStream` delivers
                // its very first `CMSampleBuffer` on `_sampleQueue` microseconds before the completion block
                // runs, `ingestScreenSampleBuffer:fromStream:` accepts and encodes it immediately!
                BOOL armed = NO;
                os_unfair_lock_lock(&cap->_lock);
                if (cap->_streamGen == myGen
                    && atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire) == stopEpoch) {
                    cap->_stream = stream;
                    cap->_activeFilter = filter;
                    cap->_excludedWindowIds = matchedExcludedIds;
                    cap->_checkedExclusionGen = exclGenSnap;
                    if (isMacos12Workaround) {
                        cap->_checkedMacos12AppGen = appGenSnap;
                        cap->_lastMacos12PidScanNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                        cap->_macos12KnownOnScreenPids = knownPidsSnap;
                    }
                    cap->_exclusionFailStreak = 0;
                    cap->_exclusionBackoffUntilNs = 0;
                    cap->_firstFrameSem = firstFrameSem;
                    cap->_displayId = target.displayID;
                    cap->_srcDisplayW = srcW;
                    cap->_srcDisplayH = srcH;
                    cap->_configuredOutW = outW;
                    cap->_configuredOutH = outH;
                    cap->_streamCfgFps = clampedFps;
                    cap->_lastStreamFpsUpdateNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                    if (!cap->_fpsExplicitlySet) {
                        cap->_targetFps = clampedFps;
                    }
                    cap->_active = YES;
                    cap->_forceKeyframe = YES;
                    cap->_idleSettleLeft = 2;
                    armed = YES;
                }
                os_unfair_lock_unlock(&cap->_lock);
                if (!armed) {
                    NSError *rmPreErr = nil;
                    [stream removeStreamOutput:cap type:SCStreamOutputTypeScreen error:&rmPreErr];
                    (void)rmPreErr;
                    resultCode = -5;
                    dispatch_semaphore_signal(sem);
                    return;
                }

                [stream startCaptureWithCompletionHandler:^(NSError * _Nullable startErr) {
                    @autoreleasepool {
                    if (startErr) {
                        os_unfair_lock_lock(&cap->_lock);
                        if (cap->_streamGen == myGen) {
                            cap->_active = NO;
                            cap->_stream = nil;
                            cap->_activeFilter = nil;
                            cap->_excludedWindowIds = nil;
                            cap->_checkedMacos12AppGen = 0;
                            cap->_lastMacos12PidScanNs = 0;
                            cap->_macos12KnownOnScreenPids = nil;
                            cap->_firstFrameSem = nil;
                        }
                        os_unfair_lock_unlock(&cap->_lock);
                        if (kuku_is_sck_permission_denied_error(startErr)) {
                            gScreenCaptureConfirmed = 0;
                            resultCode = -4;
                        } else {
                            resultCode = -5;
                        }
                    } else {
                        gScreenCaptureConfirmed = 1;
                        atomic_store_explicit(&g_audio_tcc_denied_until_ns, 0, memory_order_release);
                        BOOL superseded = NO;
                        os_unfair_lock_lock(&cap->_lock);
                        if (cap->_streamGen != myGen
                            || atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire) != stopEpoch) {
                            superseded = YES;
                            if (cap->_stream == stream) {
                                cap->_active = NO;
                                cap->_stream = nil;
                                cap->_activeFilter = nil;
                                cap->_excludedWindowIds = nil;
                                cap->_checkedMacos12AppGen = 0;
                                cap->_lastMacos12PidScanNs = 0;
                                cap->_macos12KnownOnScreenPids = nil;
                                cap->_firstFrameSem = nil;
                            }
                        }
                        os_unfair_lock_unlock(&cap->_lock);
                        if (superseded) {
                            NSError *rmSupErr = nil;
                            [stream removeStreamOutput:cap type:SCStreamOutputTypeScreen error:&rmSupErr];
                            (void)rmSupErr;
                            [stream stopCaptureWithCompletionHandler:^(NSError * _Nullable e) { (void)e; }];
                            resultCode = -5;
                        } else {
                            startedStream = stream;
                            startedFilter = filter;
                            startedCfg = cfg;
                            resultCode = 0;
                            kuku_ensure_dedicated_audio_started_async(target.displayID);
                        }
                    }
                    dispatch_semaphore_signal(sem);
                    }
                }];
                }
            }];

            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(3 * NSEC_PER_SEC)));
            if (resultCode != 0) {
                SCStream *timedOutStream = nil;
                os_unfair_lock_lock(&cap->_lock);
                if (cap->_streamGen == myGen) {
                    cap->_streamGen += 1;
                    timedOutStream = cap->_stream;
                    cap->_stream = nil;
                    cap->_active = NO;
                    cap->_activeFilter = nil;
                    cap->_excludedWindowIds = nil;
                    cap->_checkedMacos12AppGen = 0;
                    cap->_lastMacos12PidScanNs = 0;
                    cap->_macos12KnownOnScreenPids = nil;
                    cap->_firstFrameSem = nil;
                }
                os_unfair_lock_unlock(&cap->_lock);
                if (timedOutStream) {
                    NSError *rmTimeoutErr = nil;
                    [timedOutStream removeStreamOutput:cap type:SCStreamOutputTypeScreen error:&rmTimeoutErr];
                    (void)rmTimeoutErr;
                    [timedOutStream stopCaptureWithCompletionHandler:^(NSError * _Nullable e) { (void)e; }];
                }
                os_unfair_lock_lock(&gPermProbeLock);
                gLastSckStartFailAt = CFAbsoluteTimeGetCurrent();
                os_unfair_lock_unlock(&gPermProbeLock);
                finalCode = resultCode;
                return;
            }

            os_unfair_lock_lock(&gPermProbeLock);
            gLastSckStartFailAt = 0.0;
            os_unfair_lock_unlock(&gPermProbeLock);

            // Wait up to 35ms for `SCStream` to deliver & hardware-encode its initial IDR frame.
            // If the macOS desktop is 100% motionless (`SCFrameStatusIdle` / 0 dirty rects), fall back
            // immediately to `SCScreenshotManager` so reconnects ALWAYS emit an initial IDR in <50ms!
            long gotInitial = dispatch_semaphore_wait(
                firstFrameSem,
                dispatch_time(DISPATCH_TIME_NOW, (int64_t)(35 * NSEC_PER_MSEC))
            );
            if (gotInitial != 0 && startedFilter != nil && startedCfg != nil && startedStream != nil) {
                os_unfair_lock_lock(&cap->_lock);
                if (cap->_firstFrameSem == firstFrameSem) {
                    cap->_firstFrameSem = nil;
                }
                BOOL needShot = (cap->_active && cap->_streamGen == myGen && cap->_lastPixelBuf == NULL);
                os_unfair_lock_unlock(&cap->_lock);

                if (needShot) {
                    if (kuku_macos_at_least(14)) {
                        dispatch_semaphore_t shotSem = dispatch_semaphore_create(0);
                        kuku_capture_single_shot_if_available(startedFilter, startedCfg, ^(CMSampleBufferRef _Nullable sample, NSError * _Nullable shotErr) {
                            if (!shotErr && sample != NULL) {
                                CFRetain(sample);
                                dispatch_sync(cap->_sampleQueue, ^{
                                    [cap ingestScreenSampleBuffer:sample fromStream:startedStream];
                                });
                                CFRelease(sample);
                            }
                            dispatch_semaphore_signal(shotSem);
                        });
                        dispatch_semaphore_wait(shotSem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(120 * NSEC_PER_MSEC)));
                    }
                }
            }

            finalCode = 0;
        } else {
            // macOS 11.0 Big Sur – 12.2 Monterey legacy path via CoreGraphics `CGDisplayStream` (`dlsym`).
            KukuCGDisplayStreamCreateFn createFn = (KukuCGDisplayStreamCreateFn)dlsym(
                RTLD_DEFAULT,
                "CGDisplayStreamCreateWithDispatchQueue"
            );
            KukuCGDisplayStreamOpFn startFn = (KukuCGDisplayStreamOpFn)dlsym(
                RTLD_DEFAULT,
                "CGDisplayStreamStart"
            );
            if (!createFn || !startFn) {
                finalCode = -6;
                return;
            }

            CGRect bounds = CGDisplayBounds(resolvedId);
            uint32_t srcW = bounds.size.width >= 64.0 ? (uint32_t)llround(bounds.size.width) : 1280u;
            uint32_t srcH = bounds.size.height >= 64.0 ? (uint32_t)llround(bounds.size.height) : 720u;
            CGDisplayModeRef dmode = CGDisplayCopyDisplayMode(resolvedId);
            if (dmode != NULL) {
                size_t pxW = CGDisplayModeGetPixelWidth(dmode);
                size_t pxH = CGDisplayModeGetPixelHeight(dmode);
                CGDisplayModeRelease(dmode);
                kuku_normalize_rotated_pixel_dims(srcW, srcH, &pxW, &pxH);
                if (pxW >= (size_t)srcW && pxH >= (size_t)srcH && pxW <= 16384 && pxH <= 16384) {
                    srcW = (uint32_t)pxW;
                    srcH = (uint32_t)pxH;
                }
            }

            os_unfair_lock_lock(&cap->_lock);
            uint32_t activeShortCap = cap->_maxShortEdge;
            BOOL preferHevc = cap->_preferHevc;
            uint32_t preconfiguredFps = cap->_fpsExplicitlySet ? cap->_targetFps : 0;
            os_unfair_lock_unlock(&cap->_lock);

            uint32_t outW = srcW;
            uint32_t outH = srcH;
            kuku_compute_scstream_dims(srcW, srcH, activeShortCap, preferHevc, &outW, &outH);

            uint32_t clampedFps = preconfiguredFps >= 10 ? preconfiguredFps : fps;
            if (clampedFps < 10) clampedFps = 10;
            if (clampedFps > 120) clampedFps = 120;

            BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
            CFStringRef *keyShowCursorPtr = (CFStringRef *)dlsym(RTLD_DEFAULT, "kCGDisplayStreamShowCursor");
            CFStringRef *keyMinTimePtr = (CFStringRef *)dlsym(RTLD_DEFAULT, "kCGDisplayStreamMinimumFrameTime");
            CFStringRef *keyDepthPtr = (CFStringRef *)dlsym(RTLD_DEFAULT, "kCGDisplayStreamQueueDepth");
            NSMutableDictionary *props = [NSMutableDictionary dictionary];
            if (keyShowCursorPtr && *keyShowCursorPtr) {
                props[(__bridge NSString *)*keyShowCursorPtr] = @(showCursor);
            }
            if (keyMinTimePtr && *keyMinTimePtr) {
                props[(__bridge NSString *)*keyMinTimePtr] = @(1.0 / (double)clampedFps);
            }
            if (keyDepthPtr && *keyDepthPtr) {
                props[(__bridge NSString *)*keyDepthPtr] = @3;
            }

            dispatch_semaphore_t firstFrameSem = dispatch_semaphore_create(0);
            __weak KukuMacCaptureOutput *weakCap = cap;
            KukuCGDisplayStreamRef legacyStream = createFn(
                resolvedId,
                (size_t)outW,
                (size_t)outH,
                (int32_t)kCVPixelFormatType_32BGRA,
                (__bridge CFDictionaryRef)props,
                cap->_sampleQueue,
                ^(int32_t status, uint64_t displayTime, IOSurfaceRef _Nullable frameSurface, const void * _Nullable updateRef) {
                    (void)displayTime;
                    (void)updateRef;
                    if (status != 0 || frameSurface == NULL) {
                        return;
                    }
                    KukuMacCaptureOutput *strongCap = weakCap;
                    if (!strongCap) {
                        return;
                    }
                    CVPixelBufferRef pb = NULL;
                    if (CVPixelBufferCreateWithIOSurface(kCFAllocatorDefault, frameSurface, NULL, &pb) == kCVReturnSuccess && pb != NULL) {
                        [strongCap ingestLegacyPixelBuffer:pb];
                        CVPixelBufferRelease(pb);
                    }
                }
            );
            if (legacyStream == NULL) {
                finalCode = -6;
                return;
            }

            os_unfair_lock_lock(&cap->_lock);
            if (cap->_streamGen == myGen) {
                cap->_legacyCgStream = (void *)legacyStream;
                cap->_firstFrameSem = firstFrameSem;
                cap->_displayId = resolvedId;
                cap->_active = YES;
                cap->_srcDisplayW = srcW;
                cap->_srcDisplayH = srcH;
                cap->_configuredOutW = outW;
                cap->_configuredOutH = outH;
                if (!cap->_fpsExplicitlySet) {
                    cap->_targetFps = clampedFps;
                }
                cap->_forceKeyframe = YES;
                cap->_idleSettleLeft = 2;
            } else {
                CFRelease((CFTypeRef)legacyStream);
                os_unfair_lock_unlock(&cap->_lock);
                finalCode = -5;
                return;
            }
            os_unfair_lock_unlock(&cap->_lock);

            if (startFn(legacyStream) != 0) {
                os_unfair_lock_lock(&cap->_lock);
                void *toStop = cap->_legacyCgStream;
                cap->_legacyCgStream = NULL;
                cap->_firstFrameSem = nil;
                cap->_active = NO;
                os_unfair_lock_unlock(&cap->_lock);
                kuku_stop_legacy_cgstream(toStop, nil);
                finalCode = -6;
                return;
            }

            gScreenCaptureConfirmed = 1;
            dispatch_semaphore_wait(
                firstFrameSem,
                dispatch_time(DISPATCH_TIME_NOW, (int64_t)(80 * NSEC_PER_MSEC))
            );
            os_unfair_lock_lock(&cap->_lock);
            if (cap->_firstFrameSem == firstFrameSem) {
                cap->_firstFrameSem = nil;
            }
            os_unfair_lock_unlock(&cap->_lock);
            finalCode = 0;
        }
    });

    return finalCode;
    }
}

int kuku_macos_capture_start(uint32_t display_id, uint32_t max_w, uint32_t max_h, uint32_t fps) {
    return kuku_macos_capture_start_ex(display_id, max_w, max_h, fps, 1);
}

void kuku_macos_capture_stop(void) {
    @autoreleasepool {
        atomic_fetch_add_explicit(&g_capture_stop_epoch, 1, memory_order_acq_rel);
        os_unfair_lock_lock(&gInitLock);
        NSArray<KukuMacCaptureOutput *> *allCaps = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
        [gCapturesByDisplay removeAllObjects];
        gPrimaryDisplayId = 0;
        gDefaultMaxShortEdge = 0;
        os_unfair_lock_unlock(&gInitLock);

        for (KukuMacCaptureOutput *cap in allCaps) {
            dispatch_sync(cap->_lifecycleQueue, ^{
                kuku_teardown_capture_instance_body(cap);
            });
        }

        kuku_stop_dedicated_audio_capture(YES);
        atomic_store_explicit(&g_audio_tcc_denied_until_ns, 0, memory_order_release);
        atomic_store_explicit(&g_last_audio_poll_ns, 0, memory_order_release);
        os_unfair_lock_lock(&gAudioRingLock);
        gAudioHead = 0;
        gAudioCount = 0;
        os_unfair_lock_unlock(&gAudioRingLock);

        os_unfair_lock_lock(&gPermProbeLock);
        gLastSckStartFailAt = 0.0;
        os_unfair_lock_unlock(&gPermProbeLock);
    }
}

void kuku_macos_capture_set_h264_mode(int enabled) {
    @autoreleasepool {
        BOOL next = (enabled != 0);
        os_unfair_lock_lock(&gInitLock);
        gDefaultPreferH264 = next;
        NSArray<KukuMacCaptureOutput *> *allCaps = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
        os_unfair_lock_unlock(&gInitLock);

        for (KukuMacCaptureOutput *cap in allCaps) {
            BOOL scheduleIdr = NO;
            os_unfair_lock_lock(&cap->_lock);
            if (cap->_preferH264 != next) {
                cap->_preferH264 = next;
                cap->_forceKeyframe = YES;
                if (!next) {
                    [cap clearH264RingLocked];
                } else {
                    scheduleIdr = YES;
                }
                if (cap->_active && cap->_stream != nil) {
                    kuku_apply_stream_output_locked(cap, NO);
                }
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (scheduleIdr) {
                kuku_schedule_cached_idr(cap, 0);
            }
        }
    }
}

void kuku_macos_capture_set_hevc_mode(int enabled) {
    @autoreleasepool {
        BOOL next = (enabled != 0);
        os_unfair_lock_lock(&gInitLock);
        gDefaultPreferHevc = next;
        NSArray<KukuMacCaptureOutput *> *allCaps = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
        os_unfair_lock_unlock(&gInitLock);

        for (KukuMacCaptureOutput *cap in allCaps) {
            BOOL codecChanged = NO;
            os_unfair_lock_lock(&cap->_lock);
            uint32_t outW = cap->_configuredOutW;
            uint32_t outH = cap->_configuredOutH;
            BOOL dimsChanged = NO;
            if (cap->_active && cap->_stream != nil && cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
                kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, next, &outW, &outH);
                dimsChanged = (outW != cap->_configuredOutW || outH != cap->_configuredOutH);
            }
            if (cap->_preferHevc != next || dimsChanged) {
                codecChanged = (cap->_preferHevc != next);
                cap->_preferHevc = next;
                cap->_forceKeyframe = YES;
                if (codecChanged) {
                    [cap clearH264RingLocked];
                }
                kuku_apply_stream_output_locked(cap, dimsChanged);
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (codecChanged) {
                kuku_schedule_cached_idr(cap, 0);
            }
        }
    }
}

void kuku_macos_capture_set_h264_bitrate(uint32_t bitrate_bps) {
    @autoreleasepool {
        if (bitrate_bps < 100000u) bitrate_bps = 100000u;
        if (bitrate_bps > 100000000u) bitrate_bps = 100000000u;
        os_unfair_lock_lock(&gInitLock);
        gDefaultBitrateBps = bitrate_bps;
        NSArray<KukuMacCaptureOutput *> *allCaps = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
        os_unfair_lock_unlock(&gInitLock);

        for (KukuMacCaptureOutput *cap in allCaps) {
            os_unfair_lock_lock(&cap->_lock);
            cap->_desiredBitrateBps = bitrate_bps;
            os_unfair_lock_unlock(&cap->_lock);

            VTCompressionSessionRef liveSession = NULL;
            float wantQual = 0.91f;
            uint8_t wantQpMin = 14u;
            uint8_t wantQpMax = 28u;
            BOOL applyQp = NO;
            os_unfair_lock_lock(&cap->_vtLock);
            if (!cap->_invalidated && cap->_vtSession != NULL) {
                BOOL crossedDown = (cap->_vtBitrateBps > 25000000u && bitrate_bps <= 25000000u);
                BOOL crossedUp = (cap->_vtBitrateBps <= 25000000u && bitrate_bps > 25000000u);
                cap->_vtBitrateBps = bitrate_bps;
                wantQual = cap->_desiredSpatialQuality;
                wantQpMin = cap->_desiredQpMin;
                wantQpMax = cap->_desiredQpMax;
                uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                if (wantQpMax >= 40u || (bitrate_bps > 0u && bitrate_bps <= 23500000u)) {
                    cap->_vtStrictCapActive = YES;
                    cap->_vtAboveHighBpsSinceNs = 0;
                } else if (bitrate_bps >= 30000000u) {
                    if (cap->_vtStrictCapActive) {
                        if (cap->_vtAboveHighBpsSinceNs == 0) {
                            cap->_vtAboveHighBpsSinceNs = nowNs;
                        } else if ((nowNs - cap->_vtAboveHighBpsSinceNs) >= 5000000000ULL) {
                            cap->_vtStrictCapActive = NO;
                            cap->_vtAboveHighBpsSinceNs = 0;
                        }
                    }
                } else {
                    cap->_vtAboveHighBpsSinceNs = 0;
                }
                BOOL strictCap = cap->_vtStrictCapActive;
                applyQp = crossedDown || crossedUp || strictCap;
                if (applyQp) {
                    uint8_t effMin = wantQpMin < 1u ? 1u : (wantQpMin > 51u ? 51u : wantQpMin);
                    uint8_t effMax = wantQpMax < effMin ? effMin : (wantQpMax > 51u ? 51u : wantQpMax);
                    if (strictCap && effMax < 44u) {
                        effMax = 44u;
                    }
                    cap->_vtQpMin = effMin;
                    cap->_vtQpMax = effMax;
                    if (!strictCap) {
                        cap->_vtQualityApplied = YES;
                    }
                }
                liveSession = (VTCompressionSessionRef)CFRetain(cap->_vtSession);
            }
            os_unfair_lock_unlock(&cap->_vtLock);
            if (liveSession) {
                if (applyQp) {
                    kuku_vt_apply_quality_and_qp_bounds(
                        liveSession, wantQual, wantQpMin, wantQpMax, bitrate_bps
                    );
                }
                kuku_vt_apply_bitrate(liveSession, bitrate_bps);
                CFRelease(liveSession);
            }
        }
    }
}

void kuku_macos_capture_set_quality_bounds(float ratio, uint8_t qp_min, uint8_t qp_max) {
    @autoreleasepool {
        uint8_t effMin = 14u;
        uint8_t effMax = 28u;
        float spatialQuality = kuku_map_spatial_quality(ratio, qp_min, qp_max, &effMin, &effMax);
        os_unfair_lock_lock(&gInitLock);
        gDefaultSpatialQuality = spatialQuality;
        gDefaultQpMin = effMin;
        gDefaultQpMax = effMax;
        NSArray<KukuMacCaptureOutput *> *allCaps = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
        os_unfair_lock_unlock(&gInitLock);

        for (KukuMacCaptureOutput *cap in allCaps) {
            VTCompressionSessionRef liveSession = NULL;
            uint32_t liveBps = 0u;
            os_unfair_lock_lock(&cap->_vtLock);
            cap->_desiredSpatialQuality = spatialQuality;
            cap->_desiredQpMin = effMin;
            cap->_desiredQpMax = effMax;
            if (!cap->_invalidated && cap->_vtSession != NULL) {
                liveBps = cap->_vtBitrateBps > 0u ? cap->_vtBitrateBps : cap->_desiredBitrateBps;
                BOOL strictCap = (liveBps > 0u && liveBps <= 25000000u) || effMax >= 40u;
                uint8_t appliedMax = (strictCap && effMax < 44u) ? 44u : effMax;
                if (fabsf(spatialQuality - cap->_vtSpatialQuality) >= 0.03f
                    || abs((int)appliedMax - (int)cap->_vtQpMax) >= 2
                    || abs((int)effMin - (int)cap->_vtQpMin) >= 2) {
                    cap->_vtSpatialQuality = spatialQuality;
                    cap->_vtQpMin = effMin;
                    cap->_vtQpMax = appliedMax;
                    if (!strictCap) {
                        cap->_vtQualityApplied = YES;
                    }
                    liveSession = (VTCompressionSessionRef)CFRetain(cap->_vtSession);
                }
            }
            os_unfair_lock_unlock(&cap->_vtLock);
            if (liveSession) {
                kuku_vt_apply_quality_and_qp_bounds(
                    liveSession, spatialQuality, effMin, effMax, liveBps
                );
                CFRelease(liveSession);
            }
        }
    }
}

void kuku_macos_capture_set_max_height(uint32_t max_h) {
    @autoreleasepool {
        if (max_h > 0 && max_h < 720) max_h = 720;
        os_unfair_lock_lock(&gInitLock);
        NSArray<KukuMacCaptureOutput *> *allCaps = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
        if (allCaps.count == 0 || max_h == 0) {
            gDefaultMaxShortEdge = max_h;
        }
        os_unfair_lock_unlock(&gInitLock);

        for (KukuMacCaptureOutput *cap in allCaps) {
            SCStream *activeStream = nil;
            SCContentFilter *activeFilter = nil;
            uint64_t expectedGen = 0;
            uint32_t targetW = 0;
            uint32_t targetH = 0;
            uint32_t curFps = 60;
            BOOL useNv12 = YES;
            os_unfair_lock_lock(&cap->_lock);
            uint32_t outW = cap->_configuredOutW;
            uint32_t outH = cap->_configuredOutH;
            BOOL hasActiveStream = (cap->_active && cap->_stream != nil && cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0);
            if (hasActiveStream) {
                kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, max_h, cap->_preferHevc, &outW, &outH);
            }
            if (cap->_maxShortEdge != max_h || (hasActiveStream && (outW != cap->_configuredOutW || outH != cap->_configuredOutH))) {
                cap->_maxShortEdge = max_h;
                cap->_forceKeyframe = YES;
                cap->_idleSettleLeft = 2;
                if (hasActiveStream && (outW != cap->_configuredOutW || outH != cap->_configuredOutH)) {
                    activeStream = cap->_stream;
                    activeFilter = cap->_activeFilter;
                    expectedGen = cap->_streamGen;
                    curFps = cap->_streamCfgFps >= cap->_targetFps ? cap->_streamCfgFps : cap->_targetFps;
                    if (curFps < 10) curFps = 10;
                    cap->_streamCfgFps = curFps;
                    cap->_lastStreamFpsUpdateNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                    useNv12 = cap->_preferH264;
                    targetW = outW;
                    targetH = outH;
                }
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (@available(macOS 12.3, *)) {
                if (activeStream && targetW >= 240 && targetH >= 240) {
                    BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                    SCStreamConfiguration *cfg = kuku_build_scstream_config(targetW, targetH, curFps, showCursor, useNv12);
                    [activeStream updateConfiguration:cfg completionHandler:^(NSError * _Nullable err) {
                        @autoreleasepool {
                            if (!err) {
                                os_unfair_lock_lock(&cap->_lock);
                                if (cap->_active && cap->_streamGen == expectedGen && cap->_stream == activeStream) {
                                    cap->_configuredOutW = targetW;
                                    cap->_configuredOutH = targetH;
                                }
                                os_unfair_lock_unlock(&cap->_lock);
                                if (activeFilter != nil && kuku_macos_at_least(14)) {
                                    kuku_capture_single_shot_if_available(activeFilter, cfg, ^(CMSampleBufferRef _Nullable sample, NSError * _Nullable shotErr) {
                                        @autoreleasepool {
                                            if (!shotErr && sample != NULL) {
                                                CFRetain(sample);
                                                dispatch_async(cap->_sampleQueue, ^{
                                                    os_unfair_lock_lock(&cap->_lock);
                                                    BOOL sameGen = (cap->_active && cap->_streamGen == expectedGen && cap->_stream == activeStream);
                                                    if (sameGen) {
                                                        cap->_forceKeyframe = YES;
                                                    }
                                                    os_unfair_lock_unlock(&cap->_lock);
                                                    if (sameGen) {
                                                        [cap ingestScreenSampleBuffer:sample fromStream:activeStream];
                                                    }
                                                    CFRelease(sample);
                                                });
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    }];
                }
            }
        }
    }
}

void kuku_macos_capture_set_fps(uint32_t fps) {
    @autoreleasepool {
        if (fps < 10) fps = 10;
        if (fps > 144) fps = 144;
        os_unfair_lock_lock(&gInitLock);
        gDefaultTargetFps = fps;
        gDefaultFpsExplicitlySet = YES;
        NSArray<KukuMacCaptureOutput *> *allCaps = gCapturesByDisplay ? [gCapturesByDisplay allValues] : @[];
        os_unfair_lock_unlock(&gInitLock);

        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        for (KukuMacCaptureOutput *cap in allCaps) {
            SCStream *activeStream = nil;
            uint32_t curW = 0;
            uint32_t curH = 0;
            BOOL useNv12 = YES;
            uint64_t deferDelayNs = 0;
            os_unfair_lock_lock(&cap->_lock);
            cap->_fpsExplicitlySet = YES;
            cap->_targetFps = fps;
            if (cap->_active && cap->_stream != nil) {
                // Quantize `SCStream` hardware capture ceiling into discrete tiers (`30`, `60`, `120`, `144`)
                // while `encodePixelBuffer` software-paces intermediate QoS FPS steps (`34 -> 42 -> 55`) at
                // 0 `WindowServer` IOSurface pool churn (`fb_a921559f`):
                // - Upward tier jump (`30 -> 60 -> 120 -> 144`): requires `fps >= 38` when leaving `30 Hz`
                //   so `29 <-> 32 FPS` jitter never flaps `SCStreamConfiguration`.
                // - Sustained downward tier step (`fps <= 30 && _streamCfgFps >= 45` after `>= 2.0s` cooldown):
                //   drops `WindowServer` capture load cleanly in Data Saver or sustained weak-net modes.
                uint32_t bucketFps = (fps <= 30u)
                    ? 30u
                    : (fps <= 60u ? 60u : (fps <= 120u ? 120u : 144u));
                BOOL allowLeave30 = (cap->_streamCfgFps > 30u || fps >= 38u);
                BOOL rampUp = (bucketFps > cap->_streamCfgFps && allowLeave30);
                BOOL wantDown = (fps <= 30u && cap->_streamCfgFps >= 45u);
                uint64_t elapsedNs = (cap->_lastStreamFpsUpdateNs > 0 && nowNs >= cap->_lastStreamFpsUpdateNs)
                    ? (nowNs - cap->_lastStreamFpsUpdateNs)
                    : 2000000000ULL;
                if ((rampUp && elapsedNs >= 800000000ULL) || (wantDown && elapsedNs >= 2000000000ULL)) {
                    cap->_streamCfgFps = bucketFps;
                    cap->_lastStreamFpsUpdateNs = nowNs;
                    activeStream = cap->_stream;
                    useNv12 = cap->_preferH264;
                    if (cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
                        kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, cap->_preferHevc, &curW, &curH);
                    } else {
                        curW = cap->_vtWidth > 0 ? cap->_vtWidth : cap->_width;
                        curH = cap->_vtHeight > 0 ? cap->_vtHeight : cap->_height;
                    }
                    fps = bucketFps;
                } else if (wantDown && !cap->_downwardFpsPending) {
                    cap->_downwardFpsPending = YES;
                    deferDelayNs = (2000000000ULL - elapsedNs) + 25000000ULL;
                } else if (rampUp && !cap->_downwardFpsPending) {
                    cap->_downwardFpsPending = YES;
                    deferDelayNs = (800000000ULL - elapsedNs) + 25000000ULL;
                }
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (@available(macOS 12.3, *)) {
                if (activeStream && curW >= 240 && curH >= 240) {
                    BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                    SCStreamConfiguration *cfg = kuku_build_scstream_config(curW, curH, fps, showCursor, useNv12);
                    [activeStream updateConfiguration:cfg completionHandler:^(NSError * _Nullable err) { (void)err; }];
                } else if (deferDelayNs > 0) {
                    dispatch_after(
                        dispatch_time(DISPATCH_TIME_NOW, (int64_t)deferDelayNs),
                        dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0),
                        ^{
                            @autoreleasepool {
                                SCStream *defStream = nil;
                                uint32_t defW = 0;
                                uint32_t defH = 0;
                                uint32_t defFps = 0;
                                BOOL defNv12 = YES;
                                uint64_t chkNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                                os_unfair_lock_lock(&cap->_lock);
                                cap->_downwardFpsPending = NO;
                                uint64_t elNs = (cap->_lastStreamFpsUpdateNs > 0 && chkNs >= cap->_lastStreamFpsUpdateNs)
                                    ? (chkNs - cap->_lastStreamFpsUpdateNs)
                                    : 2000000000ULL;
                                uint32_t tgt = cap->_targetFps >= 10u ? cap->_targetFps : 10u;
                                uint32_t defBucket = (tgt <= 30u)
                                    ? 30u
                                    : (tgt <= 60u ? 60u : (tgt <= 120u ? 120u : 144u));
                                BOOL defRampUp = (defBucket > cap->_streamCfgFps
                                    && (cap->_streamCfgFps > 30u || tgt >= 38u)
                                    && elNs >= 800000000ULL);
                                BOOL defDown = (tgt <= 30u
                                    && cap->_streamCfgFps >= 45u
                                    && elNs >= 2000000000ULL);
                                if (cap->_active
                                    && cap->_stream != nil
                                    && (defRampUp || defDown)) {
                                    defFps = defBucket;
                                    cap->_streamCfgFps = defFps;
                                    cap->_lastStreamFpsUpdateNs = chkNs;
                                    defStream = cap->_stream;
                                    defNv12 = cap->_preferH264;
                                    if (cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
                                        kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, cap->_preferHevc, &defW, &defH);
                                    } else {
                                        defW = cap->_vtWidth > 0 ? cap->_vtWidth : cap->_width;
                                        defH = cap->_vtHeight > 0 ? cap->_vtHeight : cap->_height;
                                    }
                                }
                                os_unfair_lock_unlock(&cap->_lock);
                                if (defStream && defW >= 240 && defH >= 240) {
                                    BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                                    SCStreamConfiguration *cfg = kuku_build_scstream_config(defW, defH, defFps, showCursor, defNv12);
                                    [defStream updateConfiguration:cfg completionHandler:^(NSError * _Nullable err) { (void)err; }];
                                }
                            }
                        }
                    );
                }
            }
        }
    }
}

void kuku_macos_set_shows_cursor(bool show) {
    @autoreleasepool {
        bool prev = atomic_exchange_explicit(&g_shows_cursor, show, memory_order_acq_rel);
        if (prev == show) {
            return;
        }
        NSArray<KukuMacCaptureOutput *> *allCaps = kuku_snapshot_all_captures();
        for (KukuMacCaptureOutput *cap in allCaps) {
            os_unfair_lock_lock(&cap->_lock);
            if (cap->_lastPixelBuf) {
                CVPixelBufferRelease(cap->_lastPixelBuf);
                cap->_lastPixelBuf = NULL;
            }
            cap->_lastCursorPt = CGPointMake(-99999.0, -99999.0);
            cap->_lastCursorSeed = -1;
            // Refresh an immediate single-shot IDR frame on BOTH `NO -> YES` and `YES -> NO` transitions
            // and invalidate `_lastPixelBuf` so static desktops immediately show/remove the OS cursor
            // without ever re-encoding a stale cursorless or cursor-bearing cached buffer!
            kuku_apply_stream_output_locked(cap, YES);
            os_unfair_lock_unlock(&cap->_lock);
        }
    }
}

void kuku_macos_capture_request_h264_keyframe_for_display(uint32_t display_id) {
    @autoreleasepool {
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (cap) {
            uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            os_unfair_lock_lock(&cap->_lock);
            cap->_lastPollNs = nowNs;
            os_unfair_lock_unlock(&cap->_lock);
            kuku_schedule_cached_idr(cap, 30000000ULL);
        }
    }
}

void kuku_macos_capture_request_h264_keyframe(void) {
    @autoreleasepool {
        NSArray<KukuMacCaptureOutput *> *allCaps = kuku_snapshot_all_captures();
        for (KukuMacCaptureOutput *cap in allCaps) {
            kuku_schedule_cached_idr(cap, 30000000ULL);
        }
    }
}

void kuku_macos_capture_wake(uint32_t wake_fps) {
    @autoreleasepool {
        if (wake_fps < 15) wake_fps = 15;
        if (wake_fps > 144) wake_fps = 144;
        NSArray<KukuMacCaptureOutput *> *allCaps = kuku_snapshot_all_captures();
        for (KukuMacCaptureOutput *cap in allCaps) {
            SCStream *activeStream = nil;
            uint32_t curW = 0;
            uint32_t curH = 0;
            BOOL useNv12 = YES;
            BOOL didRampFps = NO;
            os_unfair_lock_lock(&cap->_lock);
            cap->_idleSettleLeft = 2;
            if (cap->_active && cap->_stream != nil && cap->_targetFps < wake_fps) {
                didRampFps = YES;
                cap->_targetFps = wake_fps;
                if (wake_fps > cap->_streamCfgFps) {
                    cap->_streamCfgFps = wake_fps;
                    cap->_lastStreamFpsUpdateNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                    activeStream = cap->_stream;
                    useNv12 = cap->_preferH264;
                    if (cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
                        kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, cap->_preferHevc, &curW, &curH);
                    } else {
                        curW = cap->_vtWidth > 0 ? cap->_vtWidth : cap->_width;
                        curH = cap->_vtHeight > 0 ? cap->_vtHeight : cap->_height;
                    }
                }
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (didRampFps) {
                os_unfair_lock_lock(&cap->_vtLock);
                cap->_lastVtEncodeNs = 0;
                os_unfair_lock_unlock(&cap->_vtLock);
            }
            if (@available(macOS 12.3, *)) {
                if (activeStream && curW >= 240 && curH >= 240) {
                    BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                    SCStreamConfiguration *cfg = kuku_build_scstream_config(curW, curH, wake_fps, showCursor, useNv12);
                    [activeStream updateConfiguration:cfg completionHandler:^(NSError * _Nullable err) { (void)err; }];
                }
            }
        }
    }
}

void kuku_macos_sync_blackout_screen_geometry(void);

void kuku_macos_capture_notify_display_resized(uint32_t display_id) {
    @autoreleasepool {
        kuku_macos_sync_blackout_screen_geometry();
        BOOL canQuerySck = kuku_macos_preflight_screen_capture() != 0;
        NSArray<KukuMacCaptureOutput *> *allCaps = kuku_snapshot_all_captures();
        for (KukuMacCaptureOutput *cap in allCaps) {
            BOOL refreshed = NO;
            SCStream *activeStream = nil;
            uint32_t targetDisplayId = 0;
            uint64_t expectedGen = 0;
            os_unfair_lock_lock(&cap->_lock);
            if (cap->_active && cap->_stream != nil && (display_id == 0 || cap->_displayId == display_id)) {
                uint32_t did = cap->_displayId;
                CGRect bounds = CGDisplayBounds(did);
                uint32_t srcW = bounds.size.width >= 64.0 ? (uint32_t)llround(bounds.size.width) : 0;
                uint32_t srcH = bounds.size.height >= 64.0 ? (uint32_t)llround(bounds.size.height) : 0;
                kuku_resolve_display_pixel_dims(did, srcW, srcH, &srcW, &srcH);
                if (srcW >= 240 && srcH >= 240 && (srcW != cap->_srcDisplayW || srcH != cap->_srcDisplayH)) {
                    cap->_srcDisplayW = srcW;
                    cap->_srcDisplayH = srcH;
                }
                activeStream = cap->_stream;
                targetDisplayId = did;
                expectedGen = cap->_streamGen;
                kuku_apply_stream_output_locked(cap, YES);
                refreshed = YES;
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (refreshed) {
                kuku_schedule_cached_idr(cap, 0);
                if (@available(macOS 12.3, *)) {
                    if (canQuerySck && activeStream != nil && targetDisplayId != 0) {
                        BOOL isMacos12Workaround = kuku_is_macos12_sck_workaround_active();
                        uint64_t appGenSnap = isMacos12Workaround
                            ? atomic_load_explicit(&gMacos12AppSnapshotGen, memory_order_acquire)
                            : 0;
                        NSSet<NSNumber *> *liveOnScreenPidsSnap = isMacos12Workaround
                            ? kuku_collect_macos12_onscreen_window_pids()
                            : nil;
                        [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                                   onScreenWindowsOnly:NO
                                                                     completionHandler:^(SCShareableContent * _Nullable content, NSError * _Nullable error) {
                            @autoreleasepool {
                                if (error || !content || content.displays.count == 0) {
                                    return;
                                }
                                SCDisplay *target = nil;
                                for (SCDisplay *d in content.displays) {
                                    if (d.displayID == targetDisplayId) {
                                        target = d;
                                        break;
                                    }
                                }
                                if (!target) {
                                    return;
                                }
                                uint64_t exclGenSnap = atomic_load_explicit(&gExclusionGen, memory_order_acquire);
                                NSSet<NSNumber *> *matchedIds = nil;
                                NSArray<SCWindow *> *excludedWins = kuku_macos_excluded_scwindows(content, &matchedIds);
                                NSSet<NSNumber *> *knownPidsSnap = isMacos12Workaround
                                    ? kuku_merge_macos12_known_pids(content, liveOnScreenPidsSnap)
                                    : nil;
                                SCContentFilter *freshFilter = kuku_macos_display_filter(content, target, excludedWins);
                                [activeStream updateContentFilter:freshFilter completionHandler:^(NSError * _Nullable updErr) {
                                    @autoreleasepool {
                                        if (updErr) {
                                            return;
                                        }
                                        BOOL sameStream = NO;
                                        uint32_t shotW = 0;
                                        uint32_t shotH = 0;
                                        uint32_t shotFps = 60;
                                        BOOL useNv12 = YES;
                                        os_unfair_lock_lock(&cap->_lock);
                                        if (cap->_active && cap->_stream == activeStream && cap->_streamGen == expectedGen) {
                                            cap->_activeFilter = freshFilter;
                                            if (matchedIds != nil) {
                                                cap->_excludedWindowIds = matchedIds;
                                            }
                                            cap->_checkedExclusionGen = exclGenSnap;
                                            if (isMacos12Workaround) {
                                                cap->_checkedMacos12AppGen = appGenSnap;
                                                cap->_lastMacos12PidScanNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                                                cap->_macos12KnownOnScreenPids = knownPidsSnap;
                                            }
                                            cap->_exclusionFailStreak = 0;
                                            cap->_exclusionBackoffUntilNs = 0;
                                            cap->_forceKeyframe = YES;
                                            cap->_idleSettleLeft = 3;
                                            uint32_t latestSrcW = (uint32_t)target.width;
                                            uint32_t latestSrcH = (uint32_t)target.height;
                                            kuku_resolve_display_pixel_dims(targetDisplayId, latestSrcW, latestSrcH, &latestSrcW, &latestSrcH);
                                            if (latestSrcW >= 240 && latestSrcH >= 240 && (latestSrcW != cap->_srcDisplayW || latestSrcH != cap->_srcDisplayH)) {
                                                cap->_srcDisplayW = latestSrcW;
                                                cap->_srcDisplayH = latestSrcH;
                                                kuku_apply_stream_output_locked(cap, NO);
                                            }
                                            if (cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
                                                kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, cap->_preferHevc, &shotW, &shotH);
                                            } else {
                                                shotW = cap->_configuredOutW;
                                                shotH = cap->_configuredOutH;
                                            }
                                            shotFps = cap->_streamCfgFps >= cap->_targetFps ? cap->_streamCfgFps : cap->_targetFps;
                                            if (shotFps < 10) shotFps = 10;
                                            useNv12 = cap->_preferH264;
                                            sameStream = YES;
                                        }
                                        os_unfair_lock_unlock(&cap->_lock);

                                        if (sameStream && shotW >= 240 && shotH >= 240 && kuku_macos_at_least(14)) {
                                            BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                                            SCStreamConfiguration *shotCfg = kuku_build_scstream_config(shotW, shotH, shotFps, showCursor, useNv12);
                                            kuku_capture_single_shot_if_available(freshFilter, shotCfg, ^(CMSampleBufferRef _Nullable sample, NSError * _Nullable shotErr) {
                                                @autoreleasepool {
                                                    if (!shotErr && sample != NULL) {
                                                        CFRetain(sample);
                                                        dispatch_async(cap->_sampleQueue, ^{
                                                            os_unfair_lock_lock(&cap->_lock);
                                                            BOOL stillSame = (cap->_active && cap->_streamGen == expectedGen && cap->_stream == activeStream);
                                                            if (stillSame) {
                                                                cap->_forceKeyframe = YES;
                                                            }
                                                            os_unfair_lock_unlock(&cap->_lock);
                                                            if (stillSame) {
                                                                [cap ingestScreenSampleBuffer:sample fromStream:activeStream];
                                                            }
                                                            CFRelease(sample);
                                                        });
                                                    } else {
                                                        kuku_schedule_cached_idr(cap, 0);
                                                    }
                                                }
                                            });
                                        } else if (sameStream) {
                                            kuku_schedule_cached_idr(cap, 0);
                                        }
                                    }
                                }];
                            }
                        }];
                    }
                }
            }
        }
    }
}

const void *kuku_macos_copy_all_display_modes(uint32_t display_id) {
    @autoreleasepool {
        NSDictionary *opts = @{ (__bridge id)kCGDisplayShowDuplicateLowResolutionModes : @YES };
        CFArrayRef arr = CGDisplayCopyAllDisplayModes(display_id, (__bridge CFDictionaryRef)opts);
        if (!arr) {
            arr = CGDisplayCopyAllDisplayModes(display_id, NULL);
        }
        return (const void *)arr;
    }
}

#define KUKU_AUDIO_IDLE_REAP_NS (6ULL * 1000000000ULL)
#define KUKU_AUDIO_DISPLAY_CHECK_NS (2ULL * 1000000000ULL)
#define KUKU_AUDIO_STALL_WATCHDOG_NS (3ULL * 1000000000ULL)
#define KUKU_AUDIO_STALL_COOLDOWN_NS (10ULL * 1000000000ULL)
#define KUKU_AUDIO_MAX_CONSECUTIVE_STALL_REBINDS 3u

static void kuku_remove_dedicated_audio_outputs(
    SCStream *stream,
    KukuMacDedicatedAudioCapture *audioCap
) {
    if (!stream || !audioCap) {
        return;
    }
    if (@available(macOS 13.0, *)) {
        NSError *rmAudioErr = nil;
        [stream removeStreamOutput:audioCap type:SCStreamOutputTypeAudio error:&rmAudioErr];
        (void)rmAudioErr;
        NSError *rmScreenErr = nil;
        [stream removeStreamOutput:audioCap type:SCStreamOutputTypeScreen error:&rmScreenErr];
        (void)rmScreenErr;
    }
}

static void kuku_stop_dedicated_audio_stream_sync(
    SCStream *stream,
    KukuMacDedicatedAudioCapture *audioCap
) {
    if (!stream) {
        return;
    }
    if (@available(macOS 13.0, *)) {
        kuku_remove_dedicated_audio_outputs(stream, audioCap);
        dispatch_semaphore_t stopSem = dispatch_semaphore_create(0);
        [stream stopCaptureWithCompletionHandler:^(NSError * _Nullable err) {
            (void)err;
            dispatch_semaphore_signal(stopSem);
        }];
        dispatch_semaphore_wait(stopSem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(500 * NSEC_PER_MSEC)));
    }
}

static void kuku_stop_dedicated_audio_on_lifecycle_queue(KukuMacDedicatedAudioCapture *audioCap) {
    SCStream *oldStream = nil;
    os_unfair_lock_lock(&audioCap->_lock);
    audioCap->_streamGen += 1;
    oldStream = audioCap->_stream;
    audioCap->_stream = nil;
    audioCap->_active = NO;
    audioCap->_starting = NO;
    audioCap->_boundDisplayId = 0;
    audioCap->_streamStartedNs = 0;
    audioCap->_lastStallRebindNs = 0;
    audioCap->_callbacksForStream = 0;
    audioCap->_consecutiveStallRebinds = 0;
    os_unfair_lock_unlock(&audioCap->_lock);

    dispatch_async(audioCap->_audioQueue, ^{
        [audioCap resetResamplerOnAudioQueue];
    });
    if (oldStream) {
        kuku_stop_dedicated_audio_stream_sync(oldStream, audioCap);
    }
    atomic_store_explicit(&g_audio_diag_bound_display_id, 0, memory_order_release);
    uint32_t curStage = atomic_load_explicit(&g_audio_diag_stage, memory_order_acquire);
    if (curStage != KUKU_AUDIO_DIAG_STAGE_ERROR
        && curStage != KUKU_AUDIO_DIAG_STAGE_TCC_DENIED
        && curStage != KUKU_AUDIO_DIAG_STAGE_USER_STOPPED) {
        atomic_store_explicit(&g_audio_diag_stage, KUKU_AUDIO_DIAG_STAGE_IDLE, memory_order_release);
    }
}

static void kuku_stop_dedicated_audio_capture(BOOL waitSync) {
    os_unfair_lock_lock(&gAudioCapSingletonLock);
    KukuMacDedicatedAudioCapture *audioCap = gDedicatedAudioCap;
    os_unfair_lock_unlock(&gAudioCapSingletonLock);
    if (!audioCap) {
        return;
    }
    if (waitSync) {
        dispatch_sync(audioCap->_lifecycleQueue, ^{
            kuku_stop_dedicated_audio_on_lifecycle_queue(audioCap);
        });
    } else {
        dispatch_async(audioCap->_lifecycleQueue, ^{
            kuku_stop_dedicated_audio_on_lifecycle_queue(audioCap);
        });
    }
}

static void kuku_maybe_reap_idle_dedicated_audio(uint64_t nowNs) {
    os_unfair_lock_lock(&gAudioCapSingletonLock);
    KukuMacDedicatedAudioCapture *audioCap = gDedicatedAudioCap;
    os_unfair_lock_unlock(&gAudioCapSingletonLock);
    if (!audioCap) {
        return;
    }
    uint64_t lastPoll = atomic_load_explicit(&g_last_audio_poll_ns, memory_order_acquire);
    BOOL shouldReap = NO;
    os_unfair_lock_lock(&audioCap->_lock);
    if ((audioCap->_active || audioCap->_starting)
        && (lastPoll == 0 || (nowNs > lastPoll && (nowNs - lastPoll) > KUKU_AUDIO_IDLE_REAP_NS))) {
        shouldReap = YES;
    }
    os_unfair_lock_unlock(&audioCap->_lock);
    if (shouldReap) {
        dispatch_async(audioCap->_lifecycleQueue, ^{
            uint64_t freshNow = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            uint64_t freshPoll = atomic_load_explicit(&g_last_audio_poll_ns, memory_order_acquire);
            if (freshPoll == 0 || (freshNow > freshPoll && (freshNow - freshPoll) > KUKU_AUDIO_IDLE_REAP_NS)) {
                kuku_stop_dedicated_audio_on_lifecycle_queue(audioCap);
                atomic_store_explicit(&g_audio_diag_stage, KUKU_AUDIO_DIAG_STAGE_REAPED_IDLE, memory_order_release);
            }
        });
    }
}

static void kuku_ensure_dedicated_audio_started_async(uint32_t hintDisplayId) {
    if (@available(macOS 13.0, *)) {
    } else {
        return;
    }
    kuku_ensure_audio_route_listener();
    if (!kuku_macos_preflight_screen_capture()) {
        atomic_store_explicit(&g_audio_diag_stage, KUKU_AUDIO_DIAG_STAGE_PREFLIGHT_BLOCKED, memory_order_release);
        return;
    }
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    if (nowNs < atomic_load_explicit(&g_user_stopped_until_ns, memory_order_acquire)) {
        return;
    }
    if (kuku_audio_in_tcc_denied_cooldown(nowNs)) {
        return;
    }
    uint64_t stopEpoch = atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire);
    atomic_store_explicit(&g_last_audio_poll_ns, nowNs, memory_order_release);

    os_unfair_lock_lock(&gInitLock);
    kuku_ensure_capture_map_locked();
    os_unfair_lock_unlock(&gInitLock);

    KukuMacDedicatedAudioCapture *audioCap = kuku_get_dedicated_audio_capture();
    CFAbsoluteTime nowAbs = CFAbsoluteTimeGetCurrent();
    BOOL needTopologyRebind = NO;
    BOOL needRouteRebind = NO;
    BOOL needStallRebind = NO;

    os_unfair_lock_lock(&audioCap->_lock);
    if (audioCap->_starting) {
        os_unfair_lock_unlock(&audioCap->_lock);
        return;
    }
    if (audioCap->_active && audioCap->_stream != nil) {
        if (audioCap->_boundDisplayId != 0
            && (nowNs - audioCap->_lastOnlineCheckNs) >= KUKU_AUDIO_DISPLAY_CHECK_NS) {
            audioCap->_lastOnlineCheckNs = nowNs;
            if (!CGDisplayIsOnline(audioCap->_boundDisplayId)) {
                needTopologyRebind = YES;
            }
        }
        if (atomic_exchange_explicit(&g_audio_route_changed, 0, memory_order_acq_rel) != 0) {
            needRouteRebind = YES;
        }
        if (!needTopologyRebind && !needRouteRebind
            && audioCap->_streamStartedNs > 0
            && audioCap->_callbacksForStream == 0
            && nowNs > audioCap->_streamStartedNs
            && (nowNs - audioCap->_streamStartedNs) >= KUKU_AUDIO_STALL_WATCHDOG_NS
            && (audioCap->_lastStallRebindNs == 0
                || (nowNs > audioCap->_lastStallRebindNs
                    && (nowNs - audioCap->_lastStallRebindNs) >= KUKU_AUDIO_STALL_COOLDOWN_NS))
            && audioCap->_consecutiveStallRebinds < KUKU_AUDIO_MAX_CONSECUTIVE_STALL_REBINDS
            && !kuku_audio_in_tcc_denied_cooldown(nowNs)) {
            needStallRebind = YES;
            audioCap->_lastStallRebindNs = nowNs;
            audioCap->_consecutiveStallRebinds += 1;
        }
        if (!needTopologyRebind && !needRouteRebind && !needStallRebind) {
            os_unfair_lock_unlock(&audioCap->_lock);
            return;
        }
    } else {
        // Consume any pending route-change flag and reset stall counters before starting a fresh stream.
        atomic_store_explicit(&g_audio_route_changed, 0, memory_order_release);
        audioCap->_consecutiveStallRebinds = 0;
        audioCap->_lastStallRebindNs = 0;
    }
    if (audioCap->_lastFailAt > 0.0 && (nowAbs - audioCap->_lastFailAt) < 0.6) {
        os_unfair_lock_unlock(&audioCap->_lock);
        return;
    }
    audioCap->_starting = YES;
    audioCap->_streamStartedNs = 0;
    audioCap->_callbacksForStream = 0;
    uint64_t myGen = ++audioCap->_streamGen;
    os_unfair_lock_unlock(&audioCap->_lock);

    if (needRouteRebind) {
        atomic_fetch_add_explicit(&g_audio_diag_route_rebinds, 1, memory_order_relaxed);
        kuku_audio_diag_clear_error_and_set_stage(KUKU_AUDIO_DIAG_STAGE_ROUTE_REBIND);
    } else if (needStallRebind) {
        atomic_fetch_add_explicit(&g_audio_diag_stall_rebinds, 1, memory_order_relaxed);
        kuku_audio_diag_clear_error_and_set_stage(KUKU_AUDIO_DIAG_STAGE_STALL_REBIND);
    } else {
        kuku_audio_diag_clear_error_and_set_stage(KUKU_AUDIO_DIAG_STAGE_STARTING);
    }

    dispatch_async(audioCap->_lifecycleQueue, ^{
        if (!kuku_macos_preflight_screen_capture()) {
            os_unfair_lock_lock(&audioCap->_lock);
            if (audioCap->_streamGen == myGen) {
                audioCap->_starting = NO;
            }
            os_unfair_lock_unlock(&audioCap->_lock);
            atomic_store_explicit(&g_audio_diag_stage, KUKU_AUDIO_DIAG_STAGE_PREFLIGHT_BLOCKED, memory_order_release);
            return;
        }
        if (kuku_audio_in_tcc_denied_cooldown(clock_gettime_nsec_np(CLOCK_UPTIME_RAW))) {
            os_unfair_lock_lock(&audioCap->_lock);
            if (audioCap->_streamGen == myGen) {
                audioCap->_starting = NO;
            }
            os_unfair_lock_unlock(&audioCap->_lock);
            return;
        }

        SCStream *staleStream = nil;
        os_unfair_lock_lock(&audioCap->_lock);
        if (audioCap->_streamGen != myGen
            || atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire) != stopEpoch) {
            if (audioCap->_streamGen == myGen) {
                audioCap->_starting = NO;
            }
            os_unfair_lock_unlock(&audioCap->_lock);
            return;
        }
        staleStream = audioCap->_stream;
        audioCap->_stream = nil;
        audioCap->_active = NO;
        audioCap->_boundDisplayId = 0;
        audioCap->_streamStartedNs = 0;
        audioCap->_callbacksForStream = 0;
        os_unfair_lock_unlock(&audioCap->_lock);
        if (staleStream) {
            kuku_stop_dedicated_audio_stream_sync(staleStream, audioCap);
        }

        uint32_t preferredId = kuku_resolve_display_id(hintDisplayId);
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                   onScreenWindowsOnly:NO
                                                     completionHandler:^(SCShareableContent * _Nullable content, NSError * _Nullable error) {
            @autoreleasepool {
            if (error || !content || content.displays.count == 0) {
                os_unfair_lock_lock(&audioCap->_lock);
                if (audioCap->_streamGen == myGen) {
                    audioCap->_starting = NO;
                    audioCap->_lastFailAt = CFAbsoluteTimeGetCurrent();
                }
                os_unfair_lock_unlock(&audioCap->_lock);
                if (kuku_is_sck_user_declined_error(error)) {
                    kuku_audio_mark_tcc_denied_cooldown();
                    kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_TCC_DENIED, error.domain, (int32_t)error.code);
                } else {
                    kuku_audio_diag_set_error(
                        KUKU_AUDIO_DIAG_STAGE_ERROR,
                        error ? error.domain : @"kuku.scaudio",
                        error ? (int32_t)error.code : -1
                    );
                }
                return;
            }
            BOOL staleBeforeAudioAlloc = NO;
            os_unfair_lock_lock(&audioCap->_lock);
            staleBeforeAudioAlloc = (audioCap->_streamGen != myGen
                || atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire) != stopEpoch);
            if (staleBeforeAudioAlloc && audioCap->_streamGen == myGen) {
                audioCap->_starting = NO;
            }
            os_unfair_lock_unlock(&audioCap->_lock);
            if (staleBeforeAudioAlloc) {
                return;
            }

            SCDisplay *target = nil;
            uint32_t mainId = CGMainDisplayID();
            for (SCDisplay *d in content.displays) {
                if (mainId != 0 && d.displayID == mainId) {
                    target = d;
                    break;
                }
            }
            if (!target) {
                for (SCDisplay *d in content.displays) {
                    if (d.displayID == preferredId) {
                        target = d;
                        break;
                    }
                }
            }
            if (!target) {
                target = content.displays.firstObject;
            }

            SCContentFilter *filter = kuku_macos_display_filter(content, target, @[]);
            SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
            cfg.width = 64;
            cfg.height = 64;
            cfg.pixelFormat = kCVPixelFormatType_32BGRA;
            cfg.showsCursor = NO;
            cfg.queueDepth = 1;
            cfg.minimumFrameInterval = CMTimeMake(1, 1);
            if (@available(macOS 13.0, *)) {
                cfg.capturesAudio = YES;
                cfg.sampleRate = 48000;
                cfg.channelCount = 2;
                cfg.excludesCurrentProcessAudio = YES;
            }

            SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:audioCap];
            BOOL addedOk = NO;
            NSError *addErr = nil;
            if (@available(macOS 13.0, *)) {
                NSError *audioAddErr = nil;
                BOOL audioAdded = [stream addStreamOutput:audioCap
                                                     type:SCStreamOutputTypeAudio
                                       sampleHandlerQueue:audioCap->_audioQueue
                                                    error:&audioAddErr];
                if (audioAdded && audioAddErr == nil) {
                    NSError *screenAddErr = nil;
                    BOOL screenAdded = [stream addStreamOutput:audioCap
                                                          type:SCStreamOutputTypeScreen
                                            sampleHandlerQueue:audioCap->_audioQueue
                                                         error:&screenAddErr];
                    if (screenAdded && screenAddErr == nil) {
                        addedOk = YES;
                    } else {
                        addErr = screenAddErr;
                        NSError *rmAudioUndoErr = nil;
                        [stream removeStreamOutput:audioCap type:SCStreamOutputTypeAudio error:&rmAudioUndoErr];
                        (void)rmAudioUndoErr;
                    }
                } else {
                    addErr = audioAddErr;
                }
            }
            if (!addedOk) {
                os_unfair_lock_lock(&audioCap->_lock);
                if (audioCap->_streamGen == myGen) {
                    audioCap->_starting = NO;
                    audioCap->_lastFailAt = CFAbsoluteTimeGetCurrent();
                }
                os_unfair_lock_unlock(&audioCap->_lock);
                if (kuku_is_sck_user_declined_error(addErr)) {
                    kuku_audio_mark_tcc_denied_cooldown();
                    kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_TCC_DENIED, addErr.domain, (int32_t)addErr.code);
                } else {
                    kuku_audio_diag_set_error(
                        KUKU_AUDIO_DIAG_STAGE_ERROR,
                        addErr ? addErr.domain : @"kuku.scaudio",
                        addErr ? (int32_t)addErr.code : -2
                    );
                }
                return;
            }

            uint64_t armNowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            os_unfair_lock_lock(&audioCap->_lock);
            if (audioCap->_streamGen != myGen
                || atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire) != stopEpoch) {
                if (audioCap->_streamGen == myGen) {
                    audioCap->_starting = NO;
                }
                os_unfair_lock_unlock(&audioCap->_lock);
                kuku_remove_dedicated_audio_outputs(stream, audioCap);
                return;
            }
            audioCap->_stream = stream;
            audioCap->_boundDisplayId = target.displayID;
            audioCap->_lastOnlineCheckNs = armNowNs;
            audioCap->_streamStartedNs = armNowNs;
            audioCap->_callbacksForStream = 0;
            audioCap->_active = YES;
            os_unfair_lock_unlock(&audioCap->_lock);
            atomic_store_explicit(&g_audio_diag_bound_display_id, target.displayID, memory_order_release);

            dispatch_async(audioCap->_audioQueue, ^{
                [audioCap resetResamplerOnAudioQueue];
            });

            [stream startCaptureWithCompletionHandler:^(NSError * _Nullable startErr) {
                @autoreleasepool {
                BOOL shouldStopSuperseded = NO;
                BOOL hadCallbacks = NO;
                os_unfair_lock_lock(&audioCap->_lock);
                if (audioCap->_streamGen != myGen
                    || atomic_load_explicit(&g_capture_stop_epoch, memory_order_acquire) != stopEpoch) {
                    shouldStopSuperseded = (startErr == nil);
                    if (audioCap->_streamGen == myGen) {
                        audioCap->_starting = NO;
                    }
                    if (audioCap->_stream == stream) {
                        audioCap->_active = NO;
                        audioCap->_stream = nil;
                        audioCap->_boundDisplayId = 0;
                        audioCap->_streamStartedNs = 0;
                        audioCap->_callbacksForStream = 0;
                    }
                } else {
                    audioCap->_starting = NO;
                    if (startErr != nil) {
                        audioCap->_active = NO;
                        audioCap->_stream = nil;
                        audioCap->_boundDisplayId = 0;
                        audioCap->_streamStartedNs = 0;
                        audioCap->_callbacksForStream = 0;
                        audioCap->_lastFailAt = CFAbsoluteTimeGetCurrent();
                    } else {
                        audioCap->_lastFailAt = 0.0;
                        audioCap->_streamStartedNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                        hadCallbacks = (audioCap->_callbacksForStream > 0);
                    }
                }
                os_unfair_lock_unlock(&audioCap->_lock);

                if (shouldStopSuperseded) {
                    kuku_remove_dedicated_audio_outputs(stream, audioCap);
                    [stream stopCaptureWithCompletionHandler:^(NSError * _Nullable e) { (void)e; }];
                } else if (startErr != nil) {
                    if (kuku_is_sck_user_stopped_error(startErr)) {
                        kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_USER_STOPPED, startErr.domain, (int32_t)startErr.code);
                        kuku_handle_user_stopped_stream();
                    } else if (kuku_is_sck_user_declined_error(startErr)) {
                        kuku_audio_mark_tcc_denied_cooldown();
                        kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_TCC_DENIED, startErr.domain, (int32_t)startErr.code);
                    } else {
                        kuku_audio_diag_set_error(KUKU_AUDIO_DIAG_STAGE_ERROR, startErr.domain, (int32_t)startErr.code);
                    }
                } else {
                    atomic_store_explicit(&g_audio_tcc_denied_until_ns, 0, memory_order_release);
                    if (!hadCallbacks) {
                        kuku_audio_diag_clear_error_and_set_stage(KUKU_AUDIO_DIAG_STAGE_STARTED);
                    }
                }
                }
            }];
            }
        }];
    });
}

int kuku_macos_capture_take_audio_pcm24k(
    uint32_t after_seq,
    uint32_t *out_seq,
    int16_t *out_pcm960
) {
    if (!out_seq || !out_pcm960) return 0;
    @autoreleasepool {
        os_unfair_lock_lock(&gInitLock);
        uint32_t primaryDid = gPrimaryDisplayId;
        os_unfair_lock_unlock(&gInitLock);
        kuku_ensure_dedicated_audio_started_async(primaryDid);
        os_unfair_lock_lock(&gAudioRingLock);
        if (gAudioCount == 0) {
            os_unfair_lock_unlock(&gAudioRingLock);
            return 0;
        }
        size_t chosenOffset = gAudioCount;
        if (after_seq == 0) {
            chosenOffset = gAudioCount - 1;
        } else {
            for (size_t i = 0; i < gAudioCount; i++) {
                size_t idx = (gAudioHead + i) % KUKU_AUDIO_PCM_RING_CAP;
                if ((int32_t)(gAudioRingSeq[idx] - after_seq) > 0) {
                    chosenOffset = i;
                    break;
                }
            }
        }
        if (chosenOffset >= gAudioCount) {
            os_unfair_lock_unlock(&gAudioRingLock);
            return 0;
        }
        size_t slotIdx = (gAudioHead + chosenOffset) % KUKU_AUDIO_PCM_RING_CAP;
        *out_seq = gAudioRingSeq[slotIdx];
        memcpy(out_pcm960, gAudioRing[slotIdx], sizeof(int16_t) * KUKU_AUDIO_PCM_LEN);
        os_unfair_lock_unlock(&gAudioRingLock);
        return 1;
    }
}

int kuku_macos_capture_take_video_into_for_display(
    uint32_t display_id,
    uint32_t after_seq,
    uint8_t *dst_ptr,
    size_t dst_cap,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t *out_is_key,
    uint8_t *out_is_hevc,
    size_t *out_len,
    uint8_t *out_dirty_cols,
    uint8_t *out_dirty_mask,
    size_t dirty_mask_cap,
    size_t *out_dirty_mask_len
) {
    @autoreleasepool {
        if (out_dirty_cols) {
            *out_dirty_cols = 0;
        }
        if (out_dirty_mask_len) {
            *out_dirty_mask_len = 0;
        }
        if (out_len) {
            *out_len = 0;
        }
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        kuku_maybe_refresh_excluded_windows_for_cap(cap);
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        os_unfair_lock_lock(&cap->_lock);
        cap->_lastPollNs = nowNs;
        if (cap->_h264Count == 0) {
            BOOL needIdr = (after_seq == 0 && cap->_active && cap->_preferH264 && cap->_lastPixelBuf != NULL);
            if (after_seq == 0) {
                cap->_forceKeyframe = YES;
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (needIdr) {
                kuku_schedule_cached_idr(cap, 30000000ULL);
            }
            return 0;
        }

        KukuH264Slot *chosen = NULL;
        if (after_seq == 0) {
            for (size_t i = cap->_h264Count; i > 0; i--) {
                size_t idx = (cap->_h264Head + i - 1) % KUKU_H264_RING_CAP;
                if (cap->_h264Ring[idx].isKey && cap->_h264Ring[idx].data && cap->_h264Ring[idx].len > 0) {
                    chosen = &cap->_h264Ring[idx];
                    break;
                }
            }
            if (!chosen) {
                BOOL canSchedule = (cap->_active && cap->_preferH264 && cap->_lastPixelBuf != NULL);
                cap->_forceKeyframe = YES;
                os_unfair_lock_unlock(&cap->_lock);
                if (canSchedule) {
                    kuku_schedule_cached_idr(cap, 0);
                }
                return 0;
            }
        } else {
            KukuH264Slot *oldest = &cap->_h264Ring[cap->_h264Head];
            bool gapDetected = ((int32_t)(oldest->seq - after_seq) > 1);
            for (size_t i = cap->_h264Count; i > 0; i--) {
                size_t idx = (cap->_h264Head + i - 1) % KUKU_H264_RING_CAP;
                KukuH264Slot *s = &cap->_h264Ring[idx];
                if ((int32_t)(s->seq - after_seq) > 0 && s->isKey && s->data && s->len > 0) {
                    chosen = s;
                    break;
                }
            }
            if (!chosen) {
                if (gapDetected) {
                    BOOL canSchedule = (cap->_active
                        && cap->_preferH264
                        && cap->_lastPixelBuf != NULL
                        && !cap->_awaitingKeyframe
                        && !cap->_idrDispatchPending
                        && (cap->_lastOverflowIdrNs == 0
                            || (nowNs - cap->_lastOverflowIdrNs) >= 1500000000ULL));
                    if (canSchedule) {
                        cap->_lastOverflowIdrNs = nowNs;
                        cap->_forceKeyframe = YES;
                        cap->_awaitingKeyframe = YES;
                    }
                    os_unfair_lock_unlock(&cap->_lock);
                    if (canSchedule) {
                        kuku_schedule_cached_idr(cap, 30000000ULL);
                    }
                    return 0;
                }
                for (size_t i = 0; i < cap->_h264Count; i++) {
                    size_t idx = (cap->_h264Head + i) % KUKU_H264_RING_CAP;
                    KukuH264Slot *s = &cap->_h264Ring[idx];
                    if ((int32_t)(s->seq - after_seq) > 0 && s->data && s->len > 0) {
                        chosen = s;
                        break;
                    }
                }
            }
        }

        if (!chosen) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        if (out_len) {
            *out_len = chosen->len;
        }
        if (!dst_ptr || dst_cap < chosen->len) {
            os_unfair_lock_unlock(&cap->_lock);
            return 2;
        }
        if (cap->_highestTakenSeq == 0 || (int32_t)(chosen->seq - cap->_highestTakenSeq) > 0) {
            cap->_highestTakenSeq = chosen->seq;
        }
        memcpy(dst_ptr, chosen->data, chosen->len);
        if (!chosen->isKey && out_dirty_cols && out_dirty_mask && out_dirty_mask_len
            && chosen->dirtyMaskLen > 0 && chosen->dirtyGridCols > 0
            && (size_t)chosen->dirtyMaskLen <= dirty_mask_cap) {
            BOOL maskValid = YES;
            size_t mLen = (size_t)chosen->dirtyMaskLen;
            uint8_t cols = chosen->dirtyGridCols;
            memset(out_dirty_mask, 0, mLen);
            for (size_t i = 0; i < cap->_h264Count; i++) {
                size_t idx = (cap->_h264Head + i) % KUKU_H264_RING_CAP;
                KukuH264Slot *s = &cap->_h264Ring[idx];
                if ((int32_t)(s->seq - after_seq) > 0 && (int32_t)(chosen->seq - s->seq) >= 0) {
                    if (s->dirtyMaskLen == 0 || s->dirtyGridCols != cols || (size_t)s->dirtyMaskLen != mLen) {
                        maskValid = NO;
                        break;
                    }
                    for (size_t b = 0; b < mLen; b++) {
                        out_dirty_mask[b] |= s->dirtyMask[b];
                    }
                }
            }
            if (maskValid) {
                *out_dirty_cols = cols;
                *out_dirty_mask_len = mLen;
            }
        }
        *out_w = chosen->width;
        *out_h = chosen->height;
        *out_seq = chosen->seq;
        *out_is_key = chosen->isKey;
        if (out_is_hevc) {
            *out_is_hevc = chosen->isHevc;
        }
        os_unfair_lock_unlock(&cap->_lock);
        return 1;
    }
}

int kuku_macos_capture_take_video_with_dirty_for_display(
    uint32_t display_id,
    uint32_t after_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t *out_is_key,
    uint8_t *out_is_hevc,
    uint8_t **out_ptr,
    size_t *out_len,
    uint8_t *out_dirty_cols,
    uint8_t *out_dirty_mask,
    size_t dirty_mask_cap,
    size_t *out_dirty_mask_len
) {
    @autoreleasepool {
        if (out_dirty_cols) {
            *out_dirty_cols = 0;
        }
        if (out_dirty_mask_len) {
            *out_dirty_mask_len = 0;
        }
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        kuku_maybe_refresh_excluded_windows_for_cap(cap);
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        os_unfair_lock_lock(&cap->_lock);
        cap->_lastPollNs = nowNs;
        if (cap->_h264Count == 0) {
            BOOL needIdr = (after_seq == 0 && cap->_active && cap->_preferH264 && cap->_lastPixelBuf != NULL);
            if (after_seq == 0) {
                cap->_forceKeyframe = YES;
            }
            os_unfair_lock_unlock(&cap->_lock);
            if (needIdr) {
                kuku_schedule_cached_idr(cap, 30000000ULL);
            }
            return 0;
        }

        KukuH264Slot *chosen = NULL;
        if (after_seq == 0) {
            // Pick newest IDR keyframe for instant TTFF
            for (size_t i = cap->_h264Count; i > 0; i--) {
                size_t idx = (cap->_h264Head + i - 1) % KUKU_H264_RING_CAP;
                if (cap->_h264Ring[idx].isKey && cap->_h264Ring[idx].data && cap->_h264Ring[idx].len > 0) {
                    chosen = &cap->_h264Ring[idx];
                    break;
                }
            }
            if (!chosen) {
                BOOL canSchedule = (cap->_active && cap->_preferH264 && cap->_lastPixelBuf != NULL);
                cap->_forceKeyframe = YES;
                os_unfair_lock_unlock(&cap->_lock);
                if (canSchedule) {
                    kuku_schedule_cached_idr(cap, 0);
                }
                return 0;
            }
        } else {
            // If `after_seq` fell completely behind the 32-slot circular ring, request a fresh IDR
            KukuH264Slot *oldest = &cap->_h264Ring[cap->_h264Head];
            bool gapDetected = ((int32_t)(oldest->seq - after_seq) > 1);

            // Fast catch-up: if a newer IDR keyframe exists after `after_seq`, jump straight to it
            for (size_t i = cap->_h264Count; i > 0; i--) {
                size_t idx = (cap->_h264Head + i - 1) % KUKU_H264_RING_CAP;
                KukuH264Slot *s = &cap->_h264Ring[idx];
                if ((int32_t)(s->seq - after_seq) > 0 && s->isKey && s->data && s->len > 0) {
                    chosen = s;
                    break;
                }
            }
            if (!chosen) {
                if (gapDetected) {
                    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                    BOOL canSchedule = (cap->_active
                        && cap->_preferH264
                        && cap->_lastPixelBuf != NULL
                        && !cap->_awaitingKeyframe
                        && !cap->_idrDispatchPending
                        && (cap->_lastOverflowIdrNs == 0
                            || (nowNs - cap->_lastOverflowIdrNs) >= 1500000000ULL));
                    if (canSchedule) {
                        cap->_lastOverflowIdrNs = nowNs;
                        cap->_forceKeyframe = YES;
                        cap->_awaitingKeyframe = YES;
                    }
                    os_unfair_lock_unlock(&cap->_lock);
                    if (canSchedule) {
                        kuku_schedule_cached_idr(cap, 30000000ULL);
                    }
                    return 0;
                }
                for (size_t i = 0; i < cap->_h264Count; i++) {
                    size_t idx = (cap->_h264Head + i) % KUKU_H264_RING_CAP;
                    KukuH264Slot *s = &cap->_h264Ring[idx];
                    if ((int32_t)(s->seq - after_seq) > 0 && s->data && s->len > 0) {
                        chosen = s;
                        break;
                    }
                }
            }
        }

        if (!chosen) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        if (cap->_highestTakenSeq == 0 || (int32_t)(chosen->seq - cap->_highestTakenSeq) > 0) {
            cap->_highestTakenSeq = chosen->seq;
        }

        uint8_t *copy = (uint8_t *)malloc(chosen->len);
        if (!copy) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        memcpy(copy, chosen->data, chosen->len);
        if (!chosen->isKey && out_dirty_cols && out_dirty_mask && out_dirty_mask_len
            && chosen->dirtyMaskLen > 0 && chosen->dirtyGridCols > 0
            && (size_t)chosen->dirtyMaskLen <= dirty_mask_cap) {
            BOOL maskValid = YES;
            size_t mLen = (size_t)chosen->dirtyMaskLen;
            uint8_t cols = chosen->dirtyGridCols;
            memset(out_dirty_mask, 0, mLen);
            for (size_t i = 0; i < cap->_h264Count; i++) {
                size_t idx = (cap->_h264Head + i) % KUKU_H264_RING_CAP;
                KukuH264Slot *s = &cap->_h264Ring[idx];
                if ((int32_t)(s->seq - after_seq) > 0 && (int32_t)(chosen->seq - s->seq) >= 0) {
                    if (s->dirtyMaskLen == 0 || s->dirtyGridCols != cols || (size_t)s->dirtyMaskLen != mLen) {
                        maskValid = NO;
                        break;
                    }
                    for (size_t b = 0; b < mLen; b++) {
                        out_dirty_mask[b] |= s->dirtyMask[b];
                    }
                }
            }
            if (maskValid) {
                *out_dirty_cols = cols;
                *out_dirty_mask_len = mLen;
            }
        }
        *out_w = chosen->width;
        *out_h = chosen->height;
        *out_seq = chosen->seq;
        *out_is_key = chosen->isKey;
        if (out_is_hevc) {
            *out_is_hevc = chosen->isHevc;
        }
        *out_ptr = copy;
        *out_len = chosen->len;
        os_unfair_lock_unlock(&cap->_lock);
        return 1;
    }
}

int kuku_macos_capture_take_video_for_display(
    uint32_t display_id,
    uint32_t after_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t *out_is_key,
    uint8_t *out_is_hevc,
    uint8_t **out_ptr,
    size_t *out_len
) {
    return kuku_macos_capture_take_video_with_dirty_for_display(
        display_id, after_seq, out_w, out_h, out_seq, out_is_key, out_is_hevc, out_ptr, out_len,
        NULL, NULL, 0, NULL
    );
}

int kuku_macos_capture_take_video(
    uint32_t after_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t *out_is_key,
    uint8_t *out_is_hevc,
    uint8_t **out_ptr,
    size_t *out_len
) {
    return kuku_macos_capture_take_video_for_display(0, after_seq, out_w, out_h, out_seq, out_is_key, out_is_hevc, out_ptr, out_len);
}

int kuku_macos_capture_take_h264(
    uint32_t after_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t *out_is_key,
    uint8_t **out_ptr,
    size_t *out_len
) {
    uint8_t is_hevc = 0;
    return kuku_macos_capture_take_video_for_display(0, after_seq, out_w, out_h, out_seq, out_is_key, &is_hevc, out_ptr, out_len);
}

int kuku_macos_capture_is_active_for_display(uint32_t display_id) {
    @autoreleasepool {
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        os_unfair_lock_lock(&cap->_lock);
        int act = (cap->_active && (cap->_stream != nil || cap->_legacyCgStream != NULL || cap->_legacyFallbackTimer != nil)) ? 1 : 0;
        os_unfair_lock_unlock(&cap->_lock);
        return act;
    }
}

int kuku_macos_capture_is_active(void) {
    @autoreleasepool {
        NSArray<KukuMacCaptureOutput *> *allCaps = kuku_snapshot_all_captures();
        for (KukuMacCaptureOutput *cap in allCaps) {
            os_unfair_lock_lock(&cap->_lock);
            BOOL act = (cap->_active && (cap->_stream != nil || cap->_legacyCgStream != NULL || cap->_legacyFallbackTimer != nil));
            os_unfair_lock_unlock(&cap->_lock);
            if (act) {
                return 1;
            }
        }
        return 0;
    }
}

int kuku_macos_capture_take_user_stopped(void) {
    return atomic_exchange_explicit(&g_user_stopped_capture, 0, memory_order_acq_rel);
}

int kuku_macos_capture_has_any_stream(void) {
    @autoreleasepool {
        NSArray<KukuMacCaptureOutput *> *allCaps = kuku_snapshot_all_captures();
        for (KukuMacCaptureOutput *cap in allCaps) {
            os_unfair_lock_lock(&cap->_lock);
            BOOL hasStream = (cap->_active
                || cap->_stream != nil
                || cap->_legacyCgStream != NULL
                || cap->_legacyFallbackTimer != nil);
            os_unfair_lock_unlock(&cap->_lock);
            if (hasStream) {
                return 1;
            }
        }
        os_unfair_lock_lock(&gAudioCapSingletonLock);
        KukuMacDedicatedAudioCapture *audioCap = gDedicatedAudioCap;
        os_unfair_lock_unlock(&gAudioCapSingletonLock);
        if (audioCap) {
            os_unfair_lock_lock(&audioCap->_lock);
            BOOL hasAudio = (audioCap->_active || audioCap->_starting || audioCap->_stream != nil);
            os_unfair_lock_unlock(&audioCap->_lock);
            if (hasAudio) {
                return 1;
            }
        }
        return 0;
    }
}

uint32_t kuku_macos_capture_latest_seq_for_display(uint32_t display_id) {
    @autoreleasepool {
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        CVPixelBufferRef seedPb = NULL;
        os_unfair_lock_lock(&cap->_lock);
        BOOL wasInactiveRgbaSub = (cap->_rgbaSubscriberUntilNs <= nowNs);
        cap->_lastPollNs = nowNs;
        cap->_rgbaSubscriberUntilNs = nowNs + KUKU_RGBA_SUBSCRIBER_HOLD_NS;
        if ((wasInactiveRgbaSub || cap->_seq == 0 || cap->_rgbaBuf == NULL) && cap->_lastPixelBuf != NULL) {
            seedPb = CVPixelBufferRetain(cap->_lastPixelBuf);
        }
        uint32_t seq = cap->_seq;
        os_unfair_lock_unlock(&cap->_lock);
        if (seedPb) {
            [cap copyPixelBufferToRgbaCache:seedPb];
            CVPixelBufferRelease(seedPb);
            os_unfair_lock_lock(&cap->_lock);
            seq = cap->_seq;
            os_unfair_lock_unlock(&cap->_lock);
        }
        return seq;
    }
}

uint32_t kuku_macos_capture_latest_seq(void) {
    return kuku_macos_capture_latest_seq_for_display(0);
}

uint32_t kuku_macos_capture_latest_h264_seq_for_display(uint32_t display_id) {
    @autoreleasepool {
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        os_unfair_lock_lock(&cap->_lock);
        cap->_lastPollNs = nowNs;
        uint32_t seq = cap->_h264Seq;
        os_unfair_lock_unlock(&cap->_lock);
        return seq;
    }
}

uint32_t kuku_macos_capture_latest_h264_seq(void) {
    return kuku_macos_capture_latest_h264_seq_for_display(0);
}

/// Copies the latest captured RGBA frame for `display_id` (`0` = primary active stream) into a newly
/// malloc'd buffer returned via `*out_ptr`. Caller MUST free `*out_ptr` via `kuku_macos_free_buffer`.
int kuku_macos_capture_take_rgba_for_display(
    uint32_t display_id,
    uint32_t since_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t **out_ptr,
    size_t *out_len
) {
    @autoreleasepool {
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        kuku_maybe_refresh_excluded_windows_for_cap(cap);
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        CVPixelBufferRef seedPb = NULL;
        os_unfair_lock_lock(&cap->_lock);
        BOOL wasInactiveRgbaSub = (cap->_rgbaSubscriberUntilNs <= nowNs);
        cap->_lastPollNs = nowNs;
        cap->_rgbaSubscriberUntilNs = nowNs + KUKU_RGBA_SUBSCRIBER_HOLD_NS;
        if ((wasInactiveRgbaSub || cap->_seq == 0 || cap->_rgbaBuf == NULL) && cap->_lastPixelBuf != NULL) {
            seedPb = CVPixelBufferRetain(cap->_lastPixelBuf);
        }
        os_unfair_lock_unlock(&cap->_lock);
        if (seedPb) {
            [cap copyPixelBufferToRgbaCache:seedPb];
            CVPixelBufferRelease(seedPb);
        }

        os_unfair_lock_lock(&cap->_lock);
        if (!cap->_rgbaBuf || cap->_width == 0 || cap->_height == 0 || cap->_seq == 0 || cap->_seq == since_seq) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        size_t len = (size_t)cap->_width * (size_t)cap->_height * 4;
        uint8_t *copy = (uint8_t *)malloc(len);
        if (!copy) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        memcpy(copy, cap->_rgbaBuf, len);
        *out_w = cap->_width;
        *out_h = cap->_height;
        *out_seq = cap->_seq;
        *out_ptr = copy;
        *out_len = len;
        os_unfair_lock_unlock(&cap->_lock);
        return 1;
    }
}

int kuku_macos_capture_take_rgba(
    uint32_t since_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_seq,
    uint8_t **out_ptr,
    size_t *out_len
) {
    return kuku_macos_capture_take_rgba_for_display(0, since_seq, out_w, out_h, out_seq, out_ptr, out_len);
}

/// One-shot lazy RGBA peek for KuKu-GFX idle sharpening.
/// NEVER extends `_rgbaSubscriberUntilNs`, so subsequent 60-144Hz motion frames stay 100% zero-copy!
int kuku_macos_capture_peek_lazy_rgba_for_display(
    uint32_t display_id,
    uint32_t since_h264_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_h264_seq,
    uint8_t **out_ptr,
    size_t *out_len
) {
    @autoreleasepool {
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        CVPixelBufferRef seedPb = NULL;
        BOOL unchanged = NO;
        os_unfair_lock_lock(&cap->_lock);
        cap->_lastPollNs = nowNs;
        uint32_t h264Seq = cap->_h264Seq;
        BOOL cacheFresh = (cap->_rgbaBuf != NULL && cap->_width > 0 && cap->_height > 0 && cap->_rgbaCacheH264Seq == h264Seq);
        if (cacheFresh && h264Seq != 0 && h264Seq == since_h264_seq) {
            unchanged = YES;
        } else if (!cacheFresh && cap->_lastPixelBuf != NULL) {
            seedPb = CVPixelBufferRetain(cap->_lastPixelBuf);
        }
        os_unfair_lock_unlock(&cap->_lock);
        if (unchanged) {
            return 0;
        }
        if (seedPb) {
            [cap copyPixelBufferToRgbaCache:seedPb];
            CVPixelBufferRelease(seedPb);
        }
        os_unfair_lock_lock(&cap->_lock);
        if (!cap->_rgbaBuf || cap->_width == 0 || cap->_height == 0) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        if (cap->_rgbaCacheH264Seq != 0 && cap->_rgbaCacheH264Seq == since_h264_seq && cap->_h264Seq == since_h264_seq) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        size_t len = (size_t)cap->_width * (size_t)cap->_height * 4;
        uint8_t *copy = (uint8_t *)malloc(len);
        if (!copy) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        memcpy(copy, cap->_rgbaBuf, len);
        *out_w = cap->_width;
        *out_h = cap->_height;
        *out_h264_seq = cap->_rgbaCacheH264Seq;
        *out_ptr = copy;
        *out_len = len;
        os_unfair_lock_unlock(&cap->_lock);
        return 1;
    }
}

/// Zero-`malloc` one-shot lazy RGBA copy into a caller-owned reusable buffer for KuKu-GFX.
/// Returns `1` on copy success, `2` if `dst_cap < *out_needed_len` (caller resizes & retries),
/// or `0` if unchanged/unavailable. NEVER extends `_rgbaSubscriberUntilNs`.
int kuku_macos_capture_copy_lazy_rgba_into_for_display(
    uint32_t display_id,
    uint32_t since_h264_seq,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_h264_seq,
    uint8_t *dst_ptr,
    size_t dst_cap,
    size_t *out_needed_len
) {
    @autoreleasepool {
        KukuMacCaptureOutput *cap = kuku_lookup_capture_for_display(display_id);
        if (!cap) {
            return 0;
        }
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        CVPixelBufferRef seedPb = NULL;
        BOOL unchanged = NO;
        os_unfair_lock_lock(&cap->_lock);
        cap->_lastPollNs = nowNs;
        uint32_t h264Seq = cap->_h264Seq;
        BOOL cacheFresh = (cap->_rgbaBuf != NULL && cap->_width > 0 && cap->_height > 0 && cap->_rgbaCacheH264Seq == h264Seq);
        if (cacheFresh && h264Seq != 0 && h264Seq == since_h264_seq) {
            unchanged = YES;
        } else if (!cacheFresh && cap->_lastPixelBuf != NULL) {
            seedPb = CVPixelBufferRetain(cap->_lastPixelBuf);
        }
        os_unfair_lock_unlock(&cap->_lock);
        if (unchanged) {
            return 0;
        }
        if (seedPb) {
            [cap copyPixelBufferToRgbaCache:seedPb];
            CVPixelBufferRelease(seedPb);
        }
        os_unfair_lock_lock(&cap->_lock);
        if (!cap->_rgbaBuf || cap->_width == 0 || cap->_height == 0) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        if (cap->_rgbaCacheH264Seq != 0 && cap->_rgbaCacheH264Seq == since_h264_seq && cap->_h264Seq == since_h264_seq) {
            os_unfair_lock_unlock(&cap->_lock);
            return 0;
        }
        size_t len = (size_t)cap->_width * (size_t)cap->_height * 4;
        *out_needed_len = len;
        if (!dst_ptr || dst_cap < len) {
            os_unfair_lock_unlock(&cap->_lock);
            return 2;
        }
        memcpy(dst_ptr, cap->_rgbaBuf, len);
        *out_w = cap->_width;
        *out_h = cap->_height;
        *out_h264_seq = cap->_rgbaCacheH264Seq;
        os_unfair_lock_unlock(&cap->_lock);
        return 1;
    }
}

#include <dlfcn.h>

int kuku_macos_trigger_dock_action(int kind) {
    typedef int (*CoreDockSendNotificationFn)(CFStringRef notification, void *unused);
    static CoreDockSendNotificationFn sDockSend = NULL;
    static dispatch_once_t sDockOnce;
    dispatch_once(&sDockOnce, ^{
        sDockSend = (CoreDockSendNotificationFn)dlsym(RTLD_DEFAULT, "CoreDockSendNotification");
    });

    CFStringRef notif = NULL;
    if (kind == 1) {
        notif = CFSTR("com.apple.expose.awake");
    } else if (kind == 2) {
        notif = CFSTR("com.apple.showdesktop.awake");
    } else if (kind == 3) {
        notif = CFSTR("com.apple.expose.front.awake");
    } else if (kind == 4) {
        notif = CFSTR("com.apple.launchpad.toggle");
    }

    if (sDockSend != NULL && notif != NULL) {
        int rc = sDockSend(notif, NULL);
        if (rc == 0) {
            return 1;
        }
    }

    @autoreleasepool {
        NSTask *task = [[NSTask alloc] init];
        task.launchPath = @"/usr/bin/open";
        if (kind == 2) {
            task.arguments = @[ @"-a", @"/System/Applications/Mission Control.app", @"--args", @"1" ];
        } else {
            task.arguments = @[ @"-a", @"/System/Applications/Mission Control.app" ];
        }
        @try {
            [task launch];
            return 1;
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
    }
}

// Tag stamped onto `kCGEventSourceUserData` (`42`) of every `CGEvent` injected by `KuKu Remote`
// so the local controller `CGEventTap` never re-captures self-injected input during loopback tests.
#define KUKU_SYNTHETIC_EVENT_MAGIC 0x4B554B55524D5431LL

static uint32_t kuku_map_gesture_phase_to_cg(uint8_t krp_phase) {
    switch (krp_phase) {
        case 1: return kCGScrollPhaseBegan;     // 1
        case 2: return kCGScrollPhaseChanged;   // 2
        case 3: return kCGScrollPhaseEnded;     // 4
        case 4: return kCGScrollPhaseCancelled; // 8
        case 5: return kCGScrollPhaseMayBegin;  // 128
        default: return kCGScrollPhaseChanged;  // 2
    }
}

static void kuku_post_cg_gesture_bracket(
    CGEventSourceRef src,
    CGPoint pt,
    int64_t hid_type,
    uint64_t cg_flags
) {
    CGEventRef ev = CGEventCreate(src);
    if (!ev) return;
    CGEventSetType(ev, (CGEventType)29); // kCGEventGesture
    CGEventSetLocation(ev, pt);
    CGEventSetIntegerValueField(ev, (CGEventField)110, hid_type);
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, KUKU_SYNTHETIC_EVENT_MAGIC);
    if (cg_flags != 0) {
        CGEventSetFlags(ev, cg_flags);
    }
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
}

void kuku_macos_post_media_key(int nx_key_type, int is_down) {
    if (nx_key_type < 0 || nx_key_type > 31) return;
    CGEventRef ev = CGEventCreate(NULL);
    if (!ev) return;
    int64_t data1 = ((int64_t)nx_key_type << 16) | ((int64_t)(is_down ? 0x0a : 0x0b) << 8);
    CGEventSetType(ev, (CGEventType)14);
    CGEventSetFlags(ev, (CGEventFlags)(is_down ? 0xa00 : 0xb00));
    CGEventSetLocation(ev, CGPointZero);
    CGEventSetIntegerValueField(ev, (CGEventField)83, 8);
    CGEventSetIntegerValueField(ev, (CGEventField)149, data1);
    CGEventSetIntegerValueField(ev, (CGEventField)150, -1);
    CGEventSetIntegerValueField(ev, kCGEventSourceUserData, KUKU_SYNTHETIC_EVENT_MAGIC);
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
}

void kuku_macos_post_trackpad_gesture(
    uint8_t kind,
    uint8_t phase,
    float val,
    float aux,
    double qx,
    double qy,
    uint64_t cg_flags
) {
    CGEventSourceRef src = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
    CGPoint pt = CGPointMake(qx, qy);
    uint32_t cgPhase = kuku_map_gesture_phase_to_cg(phase);

    if (kind == 1) {
        // Magnify (two-finger pinch-to-zoom -> `NSEventTypeMagnify = 30`, hidType = 8, field 113)
        if (phase == 1) {
            kuku_post_cg_gesture_bracket(src, pt, 61, cg_flags); // NSEventTypeBeginGesture
        }
        CGEventRef ev = CGEventCreate(src);
        if (ev) {
            CGEventSetType(ev, (CGEventType)29);
            CGEventSetLocation(ev, pt);
            CGEventSetIntegerValueField(ev, (CGEventField)110, 8);
            CGEventSetDoubleValueField(ev, (CGEventField)113, (double)val);
            CGEventSetIntegerValueField(ev, (CGEventField)132, (int64_t)cgPhase);
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, KUKU_SYNTHETIC_EVENT_MAGIC);
            if (cg_flags != 0) {
                CGEventSetFlags(ev, cg_flags);
            }
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev);
        }
        if (phase == 3 || phase == 4) {
            kuku_post_cg_gesture_bracket(src, pt, 62, cg_flags); // NSEventTypeEndGesture
        }
    } else if (kind == 2) {
        // Rotate (two-finger rotate -> `NSEventTypeRotate = 18`, hidType = 5, field 114)
        if (phase == 1) {
            kuku_post_cg_gesture_bracket(src, pt, 61, cg_flags);
        }
        CGEventRef ev = CGEventCreate(src);
        if (ev) {
            CGEventSetType(ev, (CGEventType)29);
            CGEventSetLocation(ev, pt);
            CGEventSetIntegerValueField(ev, (CGEventField)110, 5);
            CGEventSetDoubleValueField(ev, (CGEventField)114, (double)val);
            CGEventSetIntegerValueField(ev, (CGEventField)132, (int64_t)cgPhase);
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, KUKU_SYNTHETIC_EVENT_MAGIC);
            if (cg_flags != 0) {
                CGEventSetFlags(ev, cg_flags);
            }
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev);
        }
        if (phase == 3 || phase == 4) {
            kuku_post_cg_gesture_bracket(src, pt, 62, cg_flags);
        }
    } else if (kind == 3) {
        // SmartMagnify (two-finger double-tap -> `NSEventTypeSmartMagnify = 32`, hidType = 22)
        kuku_post_cg_gesture_bracket(src, pt, 61, cg_flags);
        CGEventRef ev = CGEventCreate(src);
        if (ev) {
            CGEventSetType(ev, (CGEventType)29);
            CGEventSetLocation(ev, pt);
            CGEventSetIntegerValueField(ev, (CGEventField)110, 22);
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, KUKU_SYNTHETIC_EVENT_MAGIC);
            if (cg_flags != 0) {
                CGEventSetFlags(ev, cg_flags);
            }
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev);
        }
        kuku_post_cg_gesture_bracket(src, pt, 62, cg_flags);
    } else if (kind == 4) {
        // SwipeNav (three-finger app swipe -> `NSEventTypeSwipe = 31`, hidType = 16, field 115)
        // Field 115 direction bits verified via `[NSEvent eventWithCGEvent:]`:
        //   1 -> deltaY = +1.0 (Up), 2 -> deltaY = -1.0 (Down),
        //   4 -> deltaX = +1.0 (Left / Back), 8 -> deltaX = -1.0 (Right / Forward)
        int64_t dirMask = 0;
        if (fabsf(val) >= fabsf(aux)) {
            if (val < -0.05f) dirMask = 4;
            else if (val > 0.05f) dirMask = 8;
        } else {
            if (aux > 0.05f) dirMask = 1;
            else if (aux < -0.05f) dirMask = 2;
        }
        if (dirMask != 0) {
            kuku_post_cg_gesture_bracket(src, pt, 61, cg_flags);
            CGEventRef ev = CGEventCreate(src);
            if (ev) {
                CGEventSetType(ev, (CGEventType)29);
                CGEventSetLocation(ev, pt);
                CGEventSetIntegerValueField(ev, (CGEventField)110, 16);
                CGEventSetIntegerValueField(ev, (CGEventField)115, dirMask);
                CGEventSetIntegerValueField(ev, kCGEventSourceUserData, KUKU_SYNTHETIC_EVENT_MAGIC);
                if (cg_flags != 0) {
                    CGEventSetFlags(ev, cg_flags);
                }
                CGEventPost(kCGHIDEventTap, ev);
                CFRelease(ev);
            }
            kuku_post_cg_gesture_bracket(src, pt, 62, cg_flags);
        }
    }

    if (src) {
        CFRelease(src);
    }
}

void kuku_macos_free_buffer(uint8_t *ptr) {
    if (ptr) {
        free(ptr);
    }
}

typedef struct {
    uint64_t hash64;
    uint8_t kind;
} KukuCursorRefEntry;

#define KUKU_CURSOR_MASK_DIM 32
#define KUKU_MAX_CURSOR_REFS 96

static BOOL kuku_rasterize_cursor_32x32(
    NSCursor *cursor,
    uint8_t outMask[KUKU_CURSOR_MASK_DIM * KUKU_CURSOR_MASK_DIM],
    uint64_t *outHash64,
    uint16_t *outHotX,
    uint16_t *outHotY,
    int32_t *outMaskHx,
    int32_t *outMaskHy,
    size_t *outVisCount
) {
    if (!cursor) {
        return NO;
    }
    NSImage *img = cursor.image;
    if (!img) {
        return NO;
    }
    NSSize sz = img.size;
    if (sz.width < 1.0 || sz.height < 1.0) {
        return NO;
    }
    NSPoint hs = cursor.hotSpot;
    double clampedHx = hs.x < 0.0 ? 0.0 : (hs.x > sz.width ? sz.width : hs.x);
    double clampedHy = hs.y < 0.0 ? 0.0 : (hs.y > sz.height ? sz.height : hs.y);
    if (outHotX) *outHotX = (uint16_t)llround(clampedHx);
    if (outHotY) *outHotY = (uint16_t)llround(clampedHy);
    if (outMaskHx) {
        int32_t mhx = (int32_t)llround((clampedHx * (double)(KUKU_CURSOR_MASK_DIM - 1)) / sz.width);
        if (mhx < 0) mhx = 0;
        if (mhx >= KUKU_CURSOR_MASK_DIM) mhx = KUKU_CURSOR_MASK_DIM - 1;
        *outMaskHx = mhx;
    }
    if (outMaskHy) {
        int32_t mhy = (int32_t)llround((clampedHy * (double)(KUKU_CURSOR_MASK_DIM - 1)) / sz.height);
        if (mhy < 0) mhy = 0;
        if (mhy >= KUKU_CURSOR_MASK_DIM) mhy = KUKU_CURSOR_MASK_DIM - 1;
        *outMaskHy = mhy;
    }

    NSRect propRect = NSMakeRect(0.0, 0.0, KUKU_CURSOR_MASK_DIM, KUKU_CURSOR_MASK_DIM);
    CGImageRef cgImg = [img CGImageForProposedRect:&propRect context:nil hints:nil];
    if (!cgImg) {
        return NO;
    }

    uint8_t rgba[KUKU_CURSOR_MASK_DIM * KUKU_CURSOR_MASK_DIM * 4];
    memset(rgba, 0, sizeof(rgba));
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    if (!cs) {
        return NO;
    }
    CGContextRef ctx = CGBitmapContextCreate(
        rgba,
        KUKU_CURSOR_MASK_DIM,
        KUKU_CURSOR_MASK_DIM,
        8,
        KUKU_CURSOR_MASK_DIM * 4,
        cs,
        kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big
    );
    CGColorSpaceRelease(cs);
    if (!ctx) {
        return NO;
    }
    CGContextSetInterpolationQuality(ctx, kCGInterpolationMedium);
    CGContextDrawImage(ctx, CGRectMake(0.0, 0.0, KUKU_CURSOR_MASK_DIM, KUKU_CURSOR_MASK_DIM), cgImg);
    CGContextRelease(ctx);

    uint64_t h64 = 14695981039346656037ULL;
    size_t visCount = 0;
    for (size_t i = 0; i < KUKU_CURSOR_MASK_DIM * KUKU_CURSOR_MASK_DIM; i++) {
        uint8_t r = rgba[i * 4 + 0];
        uint8_t g = rgba[i * 4 + 1];
        uint8_t b = rgba[i * 4 + 2];
        uint8_t a = rgba[i * 4 + 3];
        uint8_t on = (a >= 40) ? 1 : 0;
        if (outMask) {
            outMask[i] = on;
        }
        if (a >= 32) {
            visCount += 1;
        }
        // Quantize top 4 bits of RGBA so minor Retina/color-space rounding still hashes identically
        uint8_t q = (uint8_t)(((a & 0xC0u)) | ((r & 0xC0u) >> 2) | ((g & 0xC0u) >> 4) | ((b & 0xC0u) >> 6));
        h64 ^= (uint64_t)q;
        h64 *= 1099511628211ULL;
    }
    if (outHash64) *outHash64 = h64;
    if (outVisCount) *outVisCount = visCount;
    return YES;
}

static void kuku_register_cursor_ref(
    KukuCursorRefEntry *table,
    size_t *ioCount,
    NSCursor *cursor,
    uint8_t kind
) {
    if (!cursor || !table || !ioCount || *ioCount >= KUKU_MAX_CURSOR_REFS) {
        return;
    }
    uint64_t h64 = 0;
    size_t vis = 0;
    if (!kuku_rasterize_cursor_32x32(cursor, NULL, &h64, NULL, NULL, NULL, NULL, &vis) || vis == 0) {
        return;
    }
    for (size_t i = 0; i < *ioCount; i++) {
        if (table[i].hash64 == h64) {
            return;
        }
    }
    table[*ioCount].hash64 = h64;
    table[*ioCount].kind = kind;
    *ioCount += 1;
}

static void kuku_register_private_cursor_sel(
    KukuCursorRefEntry *table,
    size_t *ioCount,
    NSString *selName,
    uint8_t kind
) {
    SEL sel = NSSelectorFromString(selName);
    Class cls = [NSCursor class];
    if (!sel || ![cls respondsToSelector:sel]) {
        return;
    }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Warc-performSelector-leaks"
    id obj = [cls performSelector:sel];
#pragma clang diagnostic pop
    if ([obj isKindOfClass:[NSCursor class]]) {
        kuku_register_cursor_ref(table, ioCount, (NSCursor *)obj, kind);
    }
}

static uint8_t kuku_fallback_cursor_shape_at_point(CGPoint pt) {
    // 1. Check topmost visible normal window border/corner resize band (`±5pt`)
    CFArrayRef winList = CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID
    );
    if (winList) {
        CFIndex total = CFArrayGetCount(winList);
        for (CFIndex i = 0; i < total; i++) {
            NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(winList, i);
            if (![info isKindOfClass:[NSDictionary class]]) continue;
            if ([info[(__bridge id)kCGWindowLayer] intValue] != 0) continue;
            NSDictionary *bdict = info[(__bridge id)kCGWindowBounds];
            CGRect r = CGRectZero;
            if (!bdict || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bdict, &r)) {
                continue;
            }
            if (r.size.width < 80.0 || r.size.height < 60.0) continue;
            CGRect outer = CGRectInset(r, -5.0, -5.0);
            if (!CGRectContainsPoint(outer, pt)) {
                continue;
            }
            BOOL nearLeft = fabs(pt.x - CGRectGetMinX(r)) <= 5.0;
            BOOL nearRight = fabs(pt.x - CGRectGetMaxX(r)) <= 5.0;
            BOOL nearTop = fabs(pt.y - CGRectGetMinY(r)) <= 5.0;
            BOOL nearBottom = fabs(pt.y - CGRectGetMaxY(r)) <= 5.0;
            if ((nearTop && nearLeft) || (nearBottom && nearRight)) {
                CFRelease(winList);
                return 8; // NwseResize
            }
            if ((nearTop && nearRight) || (nearBottom && nearLeft)) {
                CFRelease(winList);
                return 9; // NeswResize
            }
            if (nearLeft || nearRight) {
                CFRelease(winList);
                return 6; // EwResize
            }
            if (nearTop || nearBottom) {
                CFRelease(winList);
                return 7; // NsResize
            }
            // Inside the topmost window's interior — stop scanning lower occluded windows!
            break;
        }
        CFRelease(winList);
    }

    // 2. Semantic AX element hit-test (`AXLink`, `AXTextField`, `AXTextArea`, `AXSplitter`)
    if (AXIsProcessTrusted()) {
        AXUIElementRef sys = AXUIElementCreateSystemWide();
        if (sys) {
            AXUIElementSetMessagingTimeout(sys, 0.015f);
            AXUIElementRef hit = NULL;
            if (AXUIElementCopyElementAtPosition(sys, (float)pt.x, (float)pt.y, &hit) == kAXErrorSuccess && hit) {
                AXUIElementSetMessagingTimeout(hit, 0.015f);
                CFTypeRef roleRef = NULL;
                uint8_t axKind = 0;
                if (AXUIElementCopyAttributeValue(hit, kAXRoleAttribute, &roleRef) == kAXErrorSuccess && roleRef) {
                    if (CFGetTypeID(roleRef) == CFStringGetTypeID()) {
                        NSString *role = (__bridge NSString *)roleRef;
                        if ([role isEqualToString:@"AXLink"]) {
                            axKind = 1; // Pointer
                        } else if ([role isEqualToString:@"AXTextField"]
                            || [role isEqualToString:@"AXTextArea"]
                            || [role isEqualToString:@"AXSecureTextField"]
                            || [role isEqualToString:@"AXComboBox"]) {
                            axKind = 2; // Text
                        } else if ([role isEqualToString:@"AXSplitter"]) {
                            CFTypeRef orientRef = NULL;
                            axKind = 6; // Default vertical divider -> EwResize
                            if (AXUIElementCopyAttributeValue(hit, kAXOrientationAttribute, &orientRef) == kAXErrorSuccess && orientRef) {
                                if (CFGetTypeID(orientRef) == CFStringGetTypeID()
                                    && [(__bridge NSString *)orientRef isEqualToString:@"AXHorizontalOrientation"]) {
                                    axKind = 7; // NsResize
                                }
                                CFRelease(orientRef);
                            }
                        }
                    }
                    CFRelease(roleRef);
                }
                CFRelease(hit);
                CFRelease(sys);
                return axKind;
            }
            CFRelease(sys);
        }
    }
    return 0;
}

static os_unfair_lock gCursorCacheLock = OS_UNFAIR_LOCK_INIT;
static uint8_t gCursorCachedKind = 0;

/// Queries the current macOS system cursor shape cleanly with `0%` idle CPU overhead:
/// - Returns `1` when resolved directly (`*out_kind` in `0..=12`, `*out_hot_x`, `*out_hot_y`),
/// - Returns `2` when an unrecognized custom app cursor bitmap was rasterized into `out_mask32`
///   (`32x32` visibility booleans + scaled `out_mask_hx` / `out_mask_hy`) for Rust geometric
///   classification (`classify_custom_cursor_mask`), after which caller caches via `kuku_macos_cache_custom_cursor_kind`.
typedef struct {
    uint8_t localMask[KUKU_CURSOR_MASK_DIM * KUKU_CURSOR_MASK_DIM];
    uint64_t h64;
    uint16_t hotX;
    uint16_t hotY;
    int32_t mhx;
    int32_t mhy;
    size_t visCount;
    BOOL ok;
    BOOL matchedKnown;
    uint8_t matchedKind;
} KukuCursorSampleResult;

int kuku_macos_query_cursor_state(
    uint8_t *out_kind,
    uint16_t *out_hot_x,
    uint16_t *out_hot_y,
    uint8_t *out_mask32,
    int32_t *out_mask_hx,
    int32_t *out_mask_hy
) {
    if (out_kind) *out_kind = 0;
    if (out_hot_x) *out_hot_x = 0;
    if (out_hot_y) *out_hot_y = 0;
    if (out_mask_hx) *out_mask_hx = 0;
    if (out_mask_hy) *out_mask_hy = 0;

    static KukuCursorRefEntry sRefs[KUKU_MAX_CURSOR_REFS];
    static size_t sRefCount = 0;
    static BOOL sRefsInitialized = NO;
    static BOOL sHasSeedCache = NO;
    static int sLastSeed = -1;
    static uint64_t sLastHash64 = 0;
    static uint64_t sLastCheckNs = 0;
    static uint16_t sCachedHotX = 0;
    static uint16_t sCachedHotY = 0;
    static CGPoint sLastFallbackPt = { -99999.0, -99999.0 };

    BOOL leftDown = CGEventSourceButtonState(kCGEventSourceStateCombinedSessionState, kCGMouseButtonLeft) ? YES : NO;
    BOOL haveSeedFn = (CGSCurrentCursorSeed != NULL);
    int curSeed = haveSeedFn ? CGSCurrentCursorSeed() : 0;
    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);

    os_unfair_lock_lock(&gCursorCacheLock);
    if (haveSeedFn && sHasSeedCache && curSeed == sLastSeed) {
        uint8_t k = (gCursorCachedKind == 4 && leftDown) ? 5 : gCursorCachedKind;
        if (out_kind) *out_kind = k;
        if (out_hot_x) *out_hot_x = sCachedHotX;
        if (out_hot_y) *out_hot_y = sCachedHotY;
        os_unfair_lock_unlock(&gCursorCacheLock);
        return 1;
    }
    if (!haveSeedFn && sLastCheckNs != 0 && (nowNs - sLastCheckNs) < 12000000ULL) {
        uint8_t k = (gCursorCachedKind == 4 && leftDown) ? 5 : gCursorCachedKind;
        if (out_kind) *out_kind = k;
        if (out_hot_x) *out_hot_x = sCachedHotX;
        if (out_hot_y) *out_hot_y = sCachedHotY;
        os_unfair_lock_unlock(&gCursorCacheLock);
        return 1;
    }
    sLastCheckNs = nowNs;
    int prevSeed = sLastSeed;
    uint64_t prevHash64 = sLastHash64;
    uint8_t prevKind = gCursorCachedKind;
    uint16_t prevHotX = sCachedHotX;
    uint16_t prevHotY = sCachedHotY;
    CGPoint prevPt = sLastFallbackPt;
    os_unfair_lock_unlock(&gCursorCacheLock);

    __block KukuCursorSampleResult sample;
    memset(&sample, 0, sizeof(sample));

    void (^mainWork)(void) = ^{
        @autoreleasepool {
            @try {
                if (!sRefsInitialized) {
                    sRefsInitialized = YES;
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor arrowCursor], 0);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor pointingHandCursor], 1);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor contextualMenuCursor], 1);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor IBeamCursor], 2);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor IBeamCursorForVerticalLayout], 2);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor crosshairCursor], 3);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor openHandCursor], 4);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor closedHandCursor], 5);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor dragCopyCursor], 5);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor dragLinkCursor], 5);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor operationNotAllowedCursor], 10);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor disappearingItemCursor], 10);

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor resizeLeftRightCursor], 6);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor resizeLeftCursor], 6);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor resizeRightCursor], 6);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor resizeUpDownCursor], 7);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor resizeUpCursor], 7);
                    kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor resizeDownCursor], 7);
#pragma clang diagnostic pop

                    if (kuku_macos_at_least(15) && [NSCursor respondsToSelector:@selector(frameResizeCursorFromPosition:inDirections:)]) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunguarded-availability-new"
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor columnResizeCursor], 6);
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor columnResizeCursorInDirections:NSHorizontalDirectionsLeft], 6);
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor columnResizeCursorInDirections:NSHorizontalDirectionsRight], 6);
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor columnResizeCursorInDirections:NSHorizontalDirectionsAll], 6);
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor rowResizeCursor], 7);
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor rowResizeCursorInDirections:NSVerticalDirectionsUp], 7);
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor rowResizeCursorInDirections:NSVerticalDirectionsDown], 7);
                        kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor rowResizeCursorInDirections:NSVerticalDirectionsAll], 7);

                        const NSCursorFrameResizeDirections dirs[3] = {
                            NSCursorFrameResizeDirectionsAll,
                            NSCursorFrameResizeDirectionsInward,
                            NSCursorFrameResizeDirectionsOutward,
                        };
                        for (size_t d = 0; d < 3; d++) {
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionLeft inDirections:dirs[d]], 6);
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionRight inDirections:dirs[d]], 6);
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionTop inDirections:dirs[d]], 7);
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionBottom inDirections:dirs[d]], 7);
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionTopLeft inDirections:dirs[d]], 8);
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionBottomRight inDirections:dirs[d]], 8);
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionTopRight inDirections:dirs[d]], 9);
                            kuku_register_cursor_ref(sRefs, &sRefCount, [NSCursor frameResizeCursorFromPosition:NSCursorFrameResizePositionBottomLeft inDirections:dirs[d]], 9);
                        }
#pragma clang diagnostic pop
                    }

                    // Pre-macOS 15 AppKit / HIServices window frame resize & wait cursor selectors
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeEastWestCursor", 6);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeEastCursor", 6);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeWestCursor", 6);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeNorthSouthCursor", 7);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeNorthCursor", 7);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeSouthCursor", 7);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeNorthWestSouthEastCursor", 8);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeNorthWestCursor", 8);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeSouthEastCursor", 8);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeNorthEastSouthWestCursor", 9);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeNorthEastCursor", 9);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_windowResizeSouthWestCursor", 9);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"_waitCursor", 11);
                    kuku_register_private_cursor_sel(sRefs, &sRefCount, @"busyButClickableCursor", 11);
                }

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
                NSCursor *cur = [NSCursor currentSystemCursor];
#pragma clang diagnostic pop
                if (cur != nil
                    && kuku_rasterize_cursor_32x32(
                        cur,
                        sample.localMask,
                        &sample.h64,
                        &sample.hotX,
                        &sample.hotY,
                        &sample.mhx,
                        &sample.mhy,
                        &sample.visCount
                    )
                    && sample.visCount > 0) {
                    sample.ok = YES;
                    for (size_t i = 0; i < sRefCount; i++) {
                        if (sRefs[i].hash64 == sample.h64) {
                            sample.matchedKnown = YES;
                            sample.matchedKind = sRefs[i].kind;
                            break;
                        }
                    }
                }
            } @catch (NSException *ex) {
                (void)ex;
                sample.ok = NO;
            }
        }
    };

    BOOL sampleCompleted = NO;
    if ([NSThread isMainThread]) {
        mainWork();
        sampleCompleted = YES;
    } else if (NSApp != nil && [NSApp isRunning]) {
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_main_queue(), ^{
            mainWork();
            dispatch_semaphore_signal(sem);
        });
        dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(80 * NSEC_PER_MSEC));
        sampleCompleted = (dispatch_semaphore_wait(sem, deadline) == 0);
    }

    @autoreleasepool {
        if (sampleCompleted && sample.ok) {
            if (prevHash64 != 0 && sample.h64 == prevHash64 && prevKind != 12) {
                os_unfair_lock_lock(&gCursorCacheLock);
                sHasSeedCache = haveSeedFn;
                sLastSeed = curSeed;
                os_unfair_lock_unlock(&gCursorCacheLock);
                uint8_t k = (prevKind == 4 && leftDown) ? 5 : prevKind;
                if (out_kind) *out_kind = k;
                if (out_hot_x) *out_hot_x = prevHotX;
                if (out_hot_y) *out_hot_y = prevHotY;
                return 1;
            }
            if (sample.matchedKnown) {
                uint8_t matched = sample.matchedKind;
                os_unfair_lock_lock(&gCursorCacheLock);
                sHasSeedCache = haveSeedFn;
                sLastSeed = curSeed;
                sLastHash64 = sample.h64;
                gCursorCachedKind = matched;
                sCachedHotX = sample.hotX;
                sCachedHotY = sample.hotY;
                os_unfair_lock_unlock(&gCursorCacheLock);
                if (out_kind) *out_kind = (matched == 4 && leftDown) ? 5 : matched;
                if (out_hot_x) *out_hot_x = sample.hotX;
                if (out_hot_y) *out_hot_y = sample.hotY;
                return 1;
            }
            if (out_mask32) {
                memcpy(out_mask32, sample.localMask, sizeof(sample.localMask));
                if (out_hot_x) *out_hot_x = sample.hotX;
                if (out_hot_y) *out_hot_y = sample.hotY;
                if (out_mask_hx) *out_mask_hx = sample.mhx;
                if (out_mask_hy) *out_mask_hy = sample.mhy;
                os_unfair_lock_lock(&gCursorCacheLock);
                sHasSeedCache = haveSeedFn;
                sLastSeed = curSeed;
                sLastHash64 = sample.h64;
                sCachedHotX = sample.hotX;
                sCachedHotY = sample.hotY;
                os_unfair_lock_unlock(&gCursorCacheLock);
                return 2;
            }
        }

        // Fallback when `currentSystemCursor` returns `nil`, main queue timed out, or rasterizes
        // `visCount == 0`: inspect topmost window resize perimeter + semantic AX element under Quartz cursor.
        CGEventRef posEv = CGEventCreate(NULL);
        CGPoint pt = posEv ? CGEventGetLocation(posEv) : CGPointZero;
        if (posEv) CFRelease(posEv);

        uint8_t fbKind = (prevKind == 12) ? 0 : prevKind;
        if (hypot(pt.x - prevPt.x, pt.y - prevPt.y) >= 1.0 || curSeed != prevSeed) {
            fbKind = kuku_fallback_cursor_shape_at_point(pt);
        }
        os_unfair_lock_lock(&gCursorCacheLock);
        sHasSeedCache = NO;
        sLastSeed = curSeed;
        sLastFallbackPt = pt;
        gCursorCachedKind = fbKind;
        sCachedHotX = 0;
        sCachedHotY = 0;
        os_unfair_lock_unlock(&gCursorCacheLock);
        if (out_kind) *out_kind = (fbKind == 4 && leftDown) ? 5 : fbKind;
        return 1;
    }
}

void kuku_macos_cache_custom_cursor_kind(uint8_t classified_kind) {
    os_unfair_lock_lock(&gCursorCacheLock);
    gCursorCachedKind = classified_kind;
    os_unfair_lock_unlock(&gCursorCacheLock);
}

uint8_t kuku_macos_current_cursor_shape(void) {
    uint8_t kind = 0;
    uint16_t hx = 0;
    uint16_t hy = 0;
    kuku_macos_query_cursor_state(&kind, &hx, &hy, NULL, NULL, NULL);
    return kind;
}

static os_unfair_lock sControllerNapLock = OS_UNFAIR_LOCK_INIT;
static id<NSObject> sControllerNapToken = nil;
static int sControllerNapActive = 0;

void kuku_macos_set_controller_app_nap_disabled(int active) {
    int want = (active != 0) ? 1 : 0;
    os_unfair_lock_lock(&sControllerNapLock);
    if (want == sControllerNapActive) {
        os_unfair_lock_unlock(&sControllerNapLock);
        return;
    }
    id<NSObject> oldToken = sControllerNapToken;
    sControllerNapToken = nil;
    sControllerNapActive = want;
    os_unfair_lock_unlock(&sControllerNapLock);

    @autoreleasepool {
        if (oldToken != nil) {
            [[NSProcessInfo processInfo] endActivity:oldToken];
        }
        if (want > 0) {
            id<NSObject> newToken = [[NSProcessInfo processInfo]
                beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep
                                  reason:@"KuKu Remote active outbound controller session"];
            os_unfair_lock_lock(&sControllerNapLock);
            if (sControllerNapActive == want && sControllerNapToken == nil) {
                sControllerNapToken = newToken;
                newToken = nil;
            }
            os_unfair_lock_unlock(&sControllerNapLock);
            if (newToken != nil) {
                [[NSProcessInfo processInfo] endActivity:newToken];
            }
        }
    }
}

static os_unfair_lock gWakeAssertionLock = OS_UNFAIR_LOCK_INIT;
static IOPMAssertionID gWakeAssertionId = kIOPMNullAssertionID;

static void kuku_macos_release_wake_assertion(void) {
    os_unfair_lock_lock(&gWakeAssertionLock);
    IOPMAssertionID oldAid = gWakeAssertionId;
    gWakeAssertionId = kIOPMNullAssertionID;
    os_unfair_lock_unlock(&gWakeAssertionLock);
    if (oldAid != kIOPMNullAssertionID) {
        IOPMAssertionRelease(oldAid);
    }
}

int kuku_macos_wake_display(void) {
    IOPMAssertionID aid = kIOPMNullAssertionID;
    IOReturn rc = IOPMAssertionDeclareUserActivity(
        CFSTR("KuKu Remote active session wake"),
        kIOPMUserActiveLocal,
        &aid
    );
    if (rc == kIOReturnSuccess && aid != kIOPMNullAssertionID) {
        os_unfair_lock_lock(&gWakeAssertionLock);
        IOPMAssertionID prevAid = gWakeAssertionId;
        gWakeAssertionId = aid;
        os_unfair_lock_unlock(&gWakeAssertionLock);
        if (prevAid != kIOPMNullAssertionID && prevAid != aid) {
            IOPMAssertionRelease(prevAid);
        }
        return 0;
    }
    return -1;
}

void kuku_macos_sync_power_assertion(int listening, int active_controllers) {
    static os_unfair_lock sPowerLock = OS_UNFAIR_LOCK_INIT;
    static id<NSObject> sActivityToken = nil;
    static int sCurrentTier = 0; // 0 = idle, 1 = standby (App Nap + system sleep disabled), 2 = active stream (+ display sleep disabled)
    static int sLastControllers = 0;

    int desiredTier = (active_controllers > 0) ? 2 : (listening != 0 ? 1 : 0);

    os_unfair_lock_lock(&sPowerLock);
    int prevTier = sCurrentTier;
    BOOL controllersChanged = (active_controllers != sLastControllers);
    sLastControllers = active_controllers;
    if (desiredTier == prevTier) {
        os_unfair_lock_unlock(&sPowerLock);
        if (controllersChanged) {
            kuku_macos_bump_exclusion_gen();
        }
        return;
    }
    id<NSObject> oldToken = sActivityToken;
    sActivityToken = nil;
    sCurrentTier = desiredTier;
    os_unfair_lock_unlock(&sPowerLock);
    if (controllersChanged) {
        kuku_macos_bump_exclusion_gen();
    }

    @autoreleasepool {
        if (oldToken != nil) {
            [[NSProcessInfo processInfo] endActivity:oldToken];
        }
        if (desiredTier > 0) {
            NSActivityOptions opts = (desiredTier >= 2)
                ? (NSActivityLatencyCritical
                    | NSActivityUserInitiated
                    | NSActivityIdleSystemSleepDisabled
                    | NSActivityIdleDisplaySleepDisabled)
                : (NSActivityUserInitiated | NSActivityIdleSystemSleepDisabled);
            NSString *reason = (desiredTier >= 2)
                ? @"KuKu Remote active desktop stream"
                : @"KuKu Remote standby host listener";
            id<NSObject> newToken = [[NSProcessInfo processInfo] beginActivityWithOptions:opts reason:reason];
            os_unfair_lock_lock(&sPowerLock);
            if (sCurrentTier == desiredTier && sActivityToken == nil) {
                sActivityToken = newToken;
                newToken = nil;
            }
            os_unfair_lock_unlock(&sPowerLock);
            if (newToken != nil) {
                [[NSProcessInfo processInfo] endActivity:newToken];
            }
        }
    }
    if (desiredTier >= 2 && prevTier < 2) {
        (void)kuku_macos_wake_display();
    } else if (desiredTier < 2 && prevTier >= 2) {
        kuku_macos_release_wake_assertion();
    }
}

void kuku_macos_install_power_sleep_observer(
    void (*on_suspend)(void),
    void (*on_resume)(void),
    void (*on_poweroff)(void)
) {
    @autoreleasepool {
        static dispatch_once_t sOnce;
        static void (*sOnSuspend)(void) = NULL;
        static void (*sOnResume)(void) = NULL;
        static void (*sOnPowerOff)(void) = NULL;
        sOnSuspend = on_suspend;
        sOnResume = on_resume;
        sOnPowerOff = on_poweroff;
        dispatch_once(&sOnce, ^{
            NSNotificationCenter *nc = [[NSWorkspace sharedWorkspace] notificationCenter];
            [nc addObserverForName:NSWorkspaceWillSleepNotification
                            object:nil
                             queue:nil
                        usingBlock:^(NSNotification * _Nonnull note) {
                (void)note;
                if (sOnSuspend != NULL) {
                    sOnSuspend();
                }
            }];
            [nc addObserverForName:NSWorkspaceDidWakeNotification
                            object:nil
                             queue:nil
                        usingBlock:^(NSNotification * _Nonnull note) {
                (void)note;
                if (sOnResume != NULL) {
                    sOnResume();
                }
            }];
            [nc addObserverForName:NSWorkspaceWillPowerOffNotification
                            object:nil
                             queue:nil
                        usingBlock:^(NSNotification * _Nonnull note) {
                (void)note;
                if (sOnPowerOff != NULL) {
                    sOnPowerOff();
                }
            }];
        });
    }
}

static void (*sOnDisplayReconfig)(uint32_t display_id, uint32_t flags) = NULL;

static void kuku_macos_display_reconfig_cb(
    CGDirectDisplayID display,
    CGDisplayChangeSummaryFlags flags,
    void *userInfo
) {
    (void)userInfo;
    // Ignore pre-commit notification (`kCGDisplayBeginConfigurationFlag`); only react after
    // WindowServer has committed the new display topology, and dispatch off the CG callback
    // queue because CoreGraphics forbids re-entering display config inside the callback.
    if ((flags & kCGDisplayBeginConfigurationFlag) != 0) {
        return;
    }
    void (*cb)(uint32_t, uint32_t) = sOnDisplayReconfig;
    if (cb == NULL) {
        return;
    }
    uint32_t did = (uint32_t)display;
    uint32_t fl = (uint32_t)flags;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        cb(did, fl);
    });
}

void kuku_macos_install_display_reconfig_observer(
    void (*on_reconfig)(uint32_t display_id, uint32_t flags)
) {
    static dispatch_once_t sReconfigOnce;
    sOnDisplayReconfig = on_reconfig;
    dispatch_once(&sReconfigOnce, ^{
        (void)CGDisplayRegisterReconfigurationCallback(kuku_macos_display_reconfig_cb, NULL);
    });
}

@interface KukuPrivacyCurtainWindow : NSWindow
@property (nonatomic, assign) uint32_t targetDisplayId;
@property (nonatomic, weak) NSTextField *hintLabel;
@end

@implementation KukuPrivacyCurtainWindow
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
- (BOOL)acceptsFirstResponder { return NO; }
@end

int kuku_macos_is_virtual_display(uint32_t displayId);
void kuku_macos_set_privacy_blackout(int enabled);
static void kuku_macos_apply_blackout_on_main(BOOL enable);

static void kuku_macos_reveal_curtains_for_gen_on_main(uint64_t expectedGen) {
    if (![NSThread isMainThread]) {
        dispatch_async(dispatch_get_main_queue(), ^{
            kuku_macos_reveal_curtains_for_gen_on_main(expectedGen);
        });
        return;
    }
    os_unfair_lock_lock(&gBlackoutLock);
    BOOL valid = (gBlackoutEnabled && gBlackoutGen == expectedGen);
    NSArray<NSWindow *> *wins = valid ? [gBlackoutWindows copy] : nil;
    os_unfair_lock_unlock(&gBlackoutLock);
    if (!wins) {
        return;
    }
    for (NSWindow *w in wins) {
        if (w.alphaValue < 1.0) {
            w.alphaValue = 1.0;
            [w displayIfNeeded];
        }
    }
}

static void kuku_macos_layout_curtain_window(KukuPrivacyCurtainWindow *win, NSRect frame) {
    if (!win) {
        return;
    }
    NSView *root = win.contentView;
    if (root) {
        root.frame = NSMakeRect(0, 0, frame.size.width, frame.size.height);
    }
    NSTextField *hint = win.hintLabel;
    if (hint) {
        [hint sizeToFit];
        CGFloat hx = (frame.size.width - hint.frame.size.width) * 0.5;
        if (hx < 16.0) hx = 16.0;
        hint.frame = NSMakeRect(hx, 36.0, hint.frame.size.width, hint.frame.size.height);
    }
    [win setFrame:frame display:YES];
}

static NSArray<NSScreen *> *kuku_macos_physical_screens_for_curtain(void) {
    NSArray<NSScreen *> *allScreens = [NSScreen screens];
    if (allScreens.count == 0) {
        return @[];
    }
    NSMutableArray<NSScreen *> *physical = [NSMutableArray arrayWithCapacity:allScreens.count];
    for (NSScreen *scr in allScreens) {
        NSNumber *scrNum = scr.deviceDescription[@"NSScreenNumber"];
        uint32_t did = scrNum ? [scrNum unsignedIntValue] : 0;
        if (did == 0 || kuku_macos_is_virtual_display(did) == 0) {
            [physical addObject:scr];
        }
    }
    return physical;
}

static void kuku_macos_sync_blackout_screen_geometry_on_main(void) {
    os_unfair_lock_lock(&gBlackoutLock);
    BOOL enabled = gBlackoutEnabled;
    NSArray<NSWindow *> *existing = enabled ? [gBlackoutWindows copy] : nil;
    os_unfair_lock_unlock(&gBlackoutLock);
    if (!enabled) {
        return;
    }
    NSArray<NSScreen *> *physical = kuku_macos_physical_screens_for_curtain();
    if (!existing || existing.count != physical.count) {
        kuku_macos_apply_blackout_on_main(YES);
        return;
    }
    BOOL allMatched = YES;
    for (NSScreen *scr in physical) {
        NSNumber *scrNum = scr.deviceDescription[@"NSScreenNumber"];
        uint32_t did = scrNum ? [scrNum unsignedIntValue] : 0;
        KukuPrivacyCurtainWindow *matched = nil;
        for (NSWindow *w in existing) {
            if ([w isKindOfClass:[KukuPrivacyCurtainWindow class]]) {
                KukuPrivacyCurtainWindow *cw = (KukuPrivacyCurtainWindow *)w;
                if (cw.targetDisplayId == did && did != 0) {
                    matched = cw;
                    break;
                }
            }
        }
        if (!matched) {
            allMatched = NO;
            break;
        }
        kuku_macos_layout_curtain_window(matched, scr.frame);
    }
    if (!allMatched) {
        kuku_macos_apply_blackout_on_main(YES);
    }
}

void kuku_macos_sync_blackout_screen_geometry(void) {
    @autoreleasepool {
        os_unfair_lock_lock(&gBlackoutLock);
        BOOL enabled = gBlackoutEnabled;
        os_unfair_lock_unlock(&gBlackoutLock);
        if (!enabled) {
            return;
        }
        if ([NSThread isMainThread]) {
            kuku_macos_sync_blackout_screen_geometry_on_main();
        } else {
            dispatch_async(dispatch_get_main_queue(), ^{
                kuku_macos_sync_blackout_screen_geometry_on_main();
            });
        }
    }
}

static void kuku_macos_refresh_stream_filter_for_blackout(uint64_t blackoutGen, BOOL revealCurtainsOnDone) {
    if (@available(macOS 12.3, *)) {
    } else {
        if (revealCurtainsOnDone) {
            kuku_macos_reveal_curtains_for_gen_on_main(blackoutGen);
        }
        return;
    }
    if (!kuku_macos_preflight_screen_capture()) {
        if (revealCurtainsOnDone) {
            kuku_macos_reveal_curtains_for_gen_on_main(blackoutGen);
        }
        return;
    }
    NSArray<KukuMacCaptureOutput *> *allCaps = kuku_snapshot_all_captures();
    NSMutableArray<KukuMacCaptureOutput *> *activeCaps = [NSMutableArray arrayWithCapacity:allCaps.count];
    for (KukuMacCaptureOutput *cap in allCaps) {
        os_unfair_lock_lock(&cap->_lock);
        BOOL isAct = (cap->_active && cap->_stream != nil);
        os_unfair_lock_unlock(&cap->_lock);
        if (isAct) {
            [activeCaps addObject:cap];
        }
    }
    if (activeCaps.count == 0) {
        if (revealCurtainsOnDone) {
            kuku_macos_reveal_curtains_for_gen_on_main(blackoutGen);
        }
        return;
    }

    if (revealCurtainsOnDone) {
        // Bounded safety watchdog: even if `SCShareableContent` or `updateContentFilter:` is delayed,
        // guarantee physical Mac displays transition to pitch black within <=140ms.
        dispatch_after(
            dispatch_time(DISPATCH_TIME_NOW, (int64_t)(140 * NSEC_PER_MSEC)),
            dispatch_get_main_queue(),
            ^{
                kuku_macos_reveal_curtains_for_gen_on_main(blackoutGen);
            }
        );
    }

    BOOL isMacos12Workaround = kuku_is_macos12_sck_workaround_active();
    uint64_t appGenSnap = isMacos12Workaround
        ? atomic_load_explicit(&gMacos12AppSnapshotGen, memory_order_acquire)
        : 0;
    NSSet<NSNumber *> *liveOnScreenPidsSnap = isMacos12Workaround
        ? kuku_collect_macos12_onscreen_window_pids()
        : nil;
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                               onScreenWindowsOnly:NO
                                                 completionHandler:^(SCShareableContent * _Nullable content, NSError * _Nullable error) {
        @autoreleasepool {
        if (error || !content || content.displays.count == 0) {
            if (revealCurtainsOnDone) {
                kuku_macos_reveal_curtains_for_gen_on_main(blackoutGen);
            }
            return;
        }
        uint64_t exclGenSnap = atomic_load_explicit(&gExclusionGen, memory_order_acquire);
        NSSet<NSNumber *> *matchedIds = nil;
        NSArray<SCWindow *> *excludedWins = kuku_macos_excluded_scwindows(content, &matchedIds);
        NSSet<NSNumber *> *knownPidsSnap = isMacos12Workaround
            ? kuku_merge_macos12_known_pids(content, liveOnScreenPidsSnap)
            : nil;
        dispatch_group_t grp = dispatch_group_create();

        for (KukuMacCaptureOutput *cap in activeCaps) {
            os_unfair_lock_lock(&cap->_lock);
            SCStream *activeStream = cap->_stream;
            uint32_t activeDisplayId = cap->_displayId;
            uint64_t expectedStreamGen = cap->_streamGen;
            BOOL isActive = (cap->_active && activeStream != nil);
            BOOL useNv12 = cap->_preferH264;
            uint32_t curW = 0;
            uint32_t curH = 0;
            if (cap->_srcDisplayW > 0 && cap->_srcDisplayH > 0) {
                kuku_compute_scstream_dims(cap->_srcDisplayW, cap->_srcDisplayH, cap->_maxShortEdge, cap->_preferHevc, &curW, &curH);
            } else {
                curW = cap->_vtWidth > 0 ? cap->_vtWidth : cap->_width;
                curH = cap->_vtHeight > 0 ? cap->_vtHeight : cap->_height;
            }
            uint32_t curFps = cap->_streamCfgFps >= cap->_targetFps ? cap->_streamCfgFps : cap->_targetFps;
            if (curFps < 10) curFps = 10;
            os_unfair_lock_unlock(&cap->_lock);
            if (!isActive || !activeStream) {
                continue;
            }

            SCDisplay *target = nil;
            for (SCDisplay *d in content.displays) {
                if (d.displayID == activeDisplayId) {
                    target = d;
                    break;
                }
            }
            if (!target) {
                target = content.displays.firstObject;
            }
            if (!target) {
                continue;
            }

            SCContentFilter *newFilter = kuku_macos_display_filter(content, target, excludedWins);
            dispatch_group_enter(grp);
            [activeStream updateContentFilter:newFilter completionHandler:^(NSError * _Nullable updErr) {
                @autoreleasepool {
                BOOL sameStream = NO;
                os_unfair_lock_lock(&cap->_lock);
                if (cap->_active && cap->_stream == activeStream && cap->_streamGen == expectedStreamGen) {
                    if (!updErr) {
                        cap->_activeFilter = newFilter;
                        cap->_excludedWindowIds = matchedIds;
                        cap->_checkedExclusionGen = exclGenSnap;
                        if (isMacos12Workaround) {
                            cap->_checkedMacos12AppGen = appGenSnap;
                            cap->_lastMacos12PidScanNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                            cap->_macos12KnownOnScreenPids = knownPidsSnap;
                        }
                        cap->_exclusionFailStreak = 0;
                        cap->_exclusionBackoffUntilNs = 0;
                    }
                    cap->_forceKeyframe = YES;
                    cap->_idleSettleLeft = 2;
                    sameStream = YES;
                }
                os_unfair_lock_unlock(&cap->_lock);

                dispatch_group_leave(grp);

                if (!updErr && sameStream && curW >= 240 && curH >= 240 && kuku_macos_at_least(14)) {
                    BOOL showCursor = atomic_load_explicit(&g_shows_cursor, memory_order_acquire) ? YES : NO;
                    SCStreamConfiguration *shotCfg = kuku_build_scstream_config(curW, curH, curFps, showCursor, useNv12);
                    kuku_capture_single_shot_if_available(newFilter, shotCfg, ^(CMSampleBufferRef _Nullable sample, NSError * _Nullable shotErr) {
                        @autoreleasepool {
                        if (!shotErr && sample != NULL) {
                            CFRetain(sample);
                            dispatch_async(cap->_sampleQueue, ^{
                                os_unfair_lock_lock(&cap->_lock);
                                BOOL stillSame = (cap->_active && cap->_streamGen == expectedStreamGen && cap->_stream == activeStream);
                                if (stillSame) {
                                    cap->_forceKeyframe = YES;
                                }
                                os_unfair_lock_unlock(&cap->_lock);
                                if (stillSame) {
                                    [cap ingestScreenSampleBuffer:sample fromStream:activeStream];
                                }
                                CFRelease(sample);
                            });
                        } else {
                            kuku_schedule_cached_idr(cap, 0);
                        }
                        }
                    });
                } else if (sameStream) {
                    kuku_schedule_cached_idr(cap, 0);
                }
                }
            }];
        }

        if (revealCurtainsOnDone) {
            dispatch_group_notify(grp, dispatch_get_main_queue(), ^{
                kuku_macos_reveal_curtains_for_gen_on_main(blackoutGen);
            });
        }
        }
    }];
}

extern void kuku_macos_on_blackout_emergency_exit(void);

static void kuku_macos_apply_blackout_on_main(BOOL enable) {
    @autoreleasepool {
        os_unfair_lock_lock(&gBlackoutLock);
        BOOL wasEnabled = gBlackoutEnabled;
        gBlackoutEnabled = enable;
        uint64_t myBlackoutGen = ++gBlackoutGen;
        kuku_macos_bump_exclusion_gen();
        if (!gBlackoutWindows) {
            gBlackoutWindows = [[NSMutableArray alloc] init];
        }
        if (!gBlackoutWindowIds) {
            gBlackoutWindowIds = [[NSMutableSet alloc] init];
        }
        NSArray<NSWindow *> *existing = [gBlackoutWindows copy];
        [gBlackoutWindows removeAllObjects];
        [gBlackoutWindowIds removeAllObjects];
        id oldGlobalMon = gBlackoutGlobalMonitor;
        id oldLocalMon = gBlackoutLocalMonitor;
        id oldScreenObs = gBlackoutScreenObserver;
        gBlackoutGlobalMonitor = nil;
        gBlackoutLocalMonitor = nil;
        gBlackoutScreenObserver = nil;
        os_unfair_lock_unlock(&gBlackoutLock);

        if (oldGlobalMon) {
            [NSEvent removeMonitor:oldGlobalMon];
        }
        if (oldLocalMon) {
            [NSEvent removeMonitor:oldLocalMon];
        }
        if (oldScreenObs) {
            [[NSNotificationCenter defaultCenter] removeObserver:oldScreenObs];
        }
        for (NSWindow *w in existing) {
            [w orderOut:nil];
            [w close];
        }

        if (!enable) {
            if (wasEnabled || existing.count > 0) {
                kuku_macos_refresh_stream_filter_for_blackout(myBlackoutGen, NO);
            }
            return;
        }

        BOOL streamCurrentlyActive = (kuku_macos_capture_is_active() != 0);
        NSArray<NSScreen *> *screens = kuku_macos_physical_screens_for_curtain();
        NSMutableArray<NSWindow *> *created = [NSMutableArray arrayWithCapacity:screens.count];
        NSMutableSet<NSNumber *> *createdIds = [NSMutableSet setWithCapacity:screens.count];

        for (NSScreen *scr in screens) {
            NSRect frame = scr.frame;
            NSNumber *scrNum = scr.deviceDescription[@"NSScreenNumber"];
            uint32_t scrDid = scrNum ? [scrNum unsignedIntValue] : 0;

            KukuPrivacyCurtainWindow *win = [[KukuPrivacyCurtainWindow alloc]
                initWithContentRect:frame
                          styleMask:NSWindowStyleMaskBorderless
                            backing:NSBackingStoreBuffered
                              defer:NO
                             screen:scr];
            win.targetDisplayId = scrDid;
            win.releasedWhenClosed = NO;
            win.hidesOnDeactivate = NO;
            win.preventsApplicationTerminationWhenModal = NO;
            win.title = @"KuKuPrivacyCurtain";
            win.backgroundColor = [NSColor blackColor];
            win.opaque = YES;
            win.hasShadow = NO;
            // Click-through + non-key borderless subclass: remote mouse clicks, drags, scrolls, and
            // AX hit-testing pass 100% straight through to macOS apps underneath!
            win.ignoresMouseEvents = YES;
            win.sharingType = NSWindowSharingNone;
            // Stage at `alphaValue = 0.0` while an `SCStream` is actively capturing so WindowServer
            // assigns `windowNumber` immediately without compositing a single black pixel onto the
            // remote video stream before `[SCStream updateContentFilter:]` excludes `win`!
            win.alphaValue = streamCurrentlyActive ? 0.0 : 1.0;
            win.level = NSScreenSaverWindowLevel + 1;
            win.collectionBehavior = (NSWindowCollectionBehaviorCanJoinAllSpaces
                | NSWindowCollectionBehaviorStationary
                | NSWindowCollectionBehaviorFullScreenAuxiliary
                | NSWindowCollectionBehaviorIgnoresCycle);

            NSView *root = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, frame.size.width, frame.size.height)];
            root.wantsLayer = YES;
            root.layer.backgroundColor = CGColorGetConstantColor(kCGColorBlack);

            NSTextField *hint = [NSTextField labelWithString:@"KuKu 远程防窥黑屏保护中  ·  按 Ctrl+Option+Cmd+B 或断开远控立即恢复屏幕"];
            hint.textColor = [NSColor colorWithWhite:1.0 alpha:0.22];
            hint.font = [NSFont systemFontOfSize:13.0 weight:NSFontWeightMedium];
            hint.alignment = NSTextAlignmentCenter;
            win.hintLabel = hint;
            [root addSubview:hint];

            win.contentView = root;
            kuku_macos_layout_curtain_window(win, frame);
            [win orderFrontRegardless];

            NSInteger num = win.windowNumber;
            if (num > 0) {
                [createdIds addObject:@((uint32_t)num)];
            }
            [created addObject:win];
        }

        NSEventModifierFlags cmdEscapeMods = (NSEventModifierFlagControl | NSEventModifierFlagOption | NSEventModifierFlagCommand);
        NSEventModifierFlags shiftEscapeMods = (NSEventModifierFlagControl | NSEventModifierFlagOption | NSEventModifierFlagShift);
        BOOL (^isExitShortcut)(NSEvent *) = ^BOOL(NSEvent *ev) {
            if (!ev || ev.keyCode != 11) {
                return NO;
            }
            NSEventModifierFlags flags = (ev.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask);
            return ((flags & cmdEscapeMods) == cmdEscapeMods) || ((flags & shiftEscapeMods) == shiftEscapeMods);
        };
        id gMon = [NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^(NSEvent * _Nonnull ev) {
            if (isExitShortcut(ev)) {
                kuku_macos_set_privacy_blackout(0);
                kuku_macos_on_blackout_emergency_exit();
            }
        }];
        id lMon = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent * _Nullable(NSEvent * _Nonnull ev) {
            if (isExitShortcut(ev)) {
                kuku_macos_set_privacy_blackout(0);
                kuku_macos_on_blackout_emergency_exit();
                return nil;
            }
            return ev;
        }];
        id scrObs = [[NSNotificationCenter defaultCenter]
            addObserverForName:NSApplicationDidChangeScreenParametersNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(__unused NSNotification * _Nonnull note) {
                        kuku_macos_sync_blackout_screen_geometry_on_main();
                    }];

        os_unfair_lock_lock(&gBlackoutLock);
        [gBlackoutWindows setArray:created];
        [gBlackoutWindowIds setSet:createdIds];
        gBlackoutGlobalMonitor = gMon;
        gBlackoutLocalMonitor = lMon;
        gBlackoutScreenObserver = scrObs;
        os_unfair_lock_unlock(&gBlackoutLock);
        kuku_macos_bump_exclusion_gen();

        kuku_macos_refresh_stream_filter_for_blackout(myBlackoutGen, streamCurrentlyActive);
    }
}

void kuku_macos_set_privacy_blackout(int enabled) {
    @autoreleasepool {
        BOOL flag = (enabled != 0);
        if ([NSThread isMainThread]) {
            kuku_macos_apply_blackout_on_main(flag);
        } else {
            dispatch_async(dispatch_get_main_queue(), ^{
                kuku_macos_apply_blackout_on_main(flag);
            });
        }
    }
}

// ============================================================================
// Dynamic Virtual Display (`CGVirtualDisplay`) & Lock-Screen Session Probe
// ============================================================================

@interface NSObject (KukuCGVirtualDisplayRuntime)
- (void)setMaxPixelsWide:(uint32_t)w;
- (void)setMaxPixelsHigh:(uint32_t)h;
- (void)setSizeInMillimeters:(CGSize)sz;
- (void)setProductID:(uint32_t)pid;
- (void)setVendorID:(uint32_t)vid;
- (void)setSerialNum:(uint32_t)sn;
- (void)setQueue:(dispatch_queue_t)q;
- (void)setDispatchQueue:(dispatch_queue_t)q;
- (void)setRedPrimary:(CGPoint)pt;
- (void)setGreenPrimary:(CGPoint)pt;
- (void)setBluePrimary:(CGPoint)pt;
- (void)setWhitePoint:(CGPoint)pt;
- (instancetype)initWithWidth:(uint32_t)w height:(uint32_t)h refreshRate:(double)hz;
- (void)setHiDPI:(uint32_t)hiDpi;
- (void)setModes:(NSArray *)modes;
- (instancetype)initWithDescriptor:(id)descriptor;
- (BOOL)applySettings:(id)settings;
- (uint32_t)displayID;
@end

static os_unfair_lock gVirtualDisplayLock = OS_UNFAIR_LOCK_INIT;
static NSMutableDictionary<NSNumber *, id> *gVirtualDisplays = nil;
static NSMutableDictionary<NSNumber *, NSValue *> *gVirtualDisplayMaxBounds = nil;
static uint32_t gNextVirtualSerial = 1;

static void kuku_compute_virtual_display_max_bounds(
    uint32_t w,
    uint32_t h,
    BOOL useHiDpi,
    uint32_t *outMaxW,
    uint32_t *outMaxH
) {
    uint32_t needW = useHiDpi ? (w * 2u) : w;
    uint32_t needH = useHiDpi ? (h * 2u) : h;
    // Default floor is 4K (3840x2160) so headless/1080p/2K virtual displays can switch up to
    // 3840x2160 (1x) or 1920x1080 @ 2x (Retina HiDPI) in-place without recreation or 6K VRAM blowup.
    uint32_t maxW = 3840u;
    uint32_t maxH = 2160u;
    if (needW > 3840u || needH > 2160u) {
        maxW = needW > 5120u ? 6144u : 5120u;
        maxH = needH > 2880u ? 3456u : 2880u;
        if (needW > maxW) maxW = (needW <= 6144u) ? ((needW + 1u) & ~1u) : 6144u;
        if (needH > maxH) maxH = (needH <= 3456u) ? ((needH + 1u) & ~1u) : 3456u;
    }
    if (outMaxW) *outMaxW = maxW;
    if (outMaxH) *outMaxH = maxH;
}

int kuku_macos_get_virtual_display_max_bounds(
    uint32_t displayId,
    uint32_t *outMaxW,
    uint32_t *outMaxH
) {
    if (displayId == 0) return -1;
    @autoreleasepool {
        os_unfair_lock_lock(&gVirtualDisplayLock);
        NSValue *savedBounds = gVirtualDisplayMaxBounds ? gVirtualDisplayMaxBounds[@(displayId)] : nil;
        os_unfair_lock_unlock(&gVirtualDisplayLock);
        if (!savedBounds) return -1;
        NSSize sz = [savedBounds sizeValue];
        if (sz.width < 800.0 || sz.height < 600.0) return -1;
        if (outMaxW) *outMaxW = (uint32_t)llround(sz.width);
        if (outMaxH) *outMaxH = (uint32_t)llround(sz.height);
        return 0;
    }
}

static dispatch_queue_t kuku_virtual_display_queue(void) {
    static dispatch_queue_t q = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        dispatch_queue_attr_t attr = dispatch_queue_attr_make_with_autorelease_frequency(
            DISPATCH_QUEUE_SERIAL,
            DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM
        );
        q = dispatch_queue_create("com.kukuvm.virtualdisplay", attr);
    });
    return q;
}

int kuku_macos_is_virtual_display(uint32_t displayId) {
    if (displayId == 0) return 0;
    @autoreleasepool {
        os_unfair_lock_lock(&gVirtualDisplayLock);
        BOOL found = (gVirtualDisplays != nil && gVirtualDisplays[@(displayId)] != nil);
        os_unfair_lock_unlock(&gVirtualDisplayLock);
        return found ? 1 : 0;
    }
}

static void kuku_append_virtual_mode_unique(
    NSMutableArray *modes,
    Class modeCls,
    uint32_t mw,
    uint32_t mh,
    double mhz,
    uint32_t maxW,
    uint32_t maxH
) {
    mw &= ~1u;
    mh &= ~1u;
    if (mw < 800 || mh < 600 || mw > maxW || mh > maxH) {
        return;
    }
    for (id existing in modes) {
        if ([existing respondsToSelector:@selector(width)] && [existing respondsToSelector:@selector(height)]) {
            uint32_t ew = (uint32_t)[[existing valueForKey:@"width"] unsignedIntValue];
            uint32_t eh = (uint32_t)[[existing valueForKey:@"height"] unsignedIntValue];
            if (ew == mw && eh == mh) {
                return;
            }
        }
    }
    id m = [[modeCls alloc] initWithWidth:mw height:mh refreshRate:mhz];
    if (m) {
        [modes addObject:m];
    }
}

static id kuku_build_virtual_display_settings(
    Class modeCls,
    Class settingsCls,
    uint32_t w,
    uint32_t h,
    double hz,
    BOOL useHiDpi,
    uint32_t maxW,
    uint32_t maxH,
    BOOL singleModeOnly
) {
    NSMutableArray *modes = [NSMutableArray arrayWithCapacity:singleModeOnly ? 3 : 12];
    kuku_append_virtual_mode_unique(modes, modeCls, w, h, hz, maxW, maxH);
    if (useHiDpi) {
        if (w * 2 <= maxW && h * 2 <= maxH) {
            kuku_append_virtual_mode_unique(modes, modeCls, w * 2, h * 2, hz, maxW, maxH);
        }
        if ((w / 2) >= 800 && (h / 2) >= 600) {
            kuku_append_virtual_mode_unique(modes, modeCls, w / 2, h / 2, hz, maxW, maxH);
        }
    }
    if (!singleModeOnly) {
        const uint32_t extraRes[9][2] = {
            {1280, 720},
            {1440, 900},
            {1600, 900},
            {1920, 1080},
            {1920, 1200},
            {2560, 1440},
            {2560, 1600},
            {3840, 2160},
            {5120, 2880},
        };
        for (size_t i = 0; i < 9; i++) {
            kuku_append_virtual_mode_unique(modes, modeCls, extraRes[i][0], extraRes[i][1], hz, maxW, maxH);
        }
        if (useHiDpi) {
            // Intermediate 2x Retina backing modes that fit cleanly inside a 4K (3840x2160) budget.
            kuku_append_virtual_mode_unique(modes, modeCls, 2880, 1800, hz, maxW, maxH);
            kuku_append_virtual_mode_unique(modes, modeCls, 3200, 1800, hz, maxW, maxH);
        }
    }

    id settings = [[settingsCls alloc] init];
    if (!settings) return nil;
    if ([settings respondsToSelector:@selector(setHiDPI:)]) {
        [settings setHiDPI:(useHiDpi ? 1 : 0)];
    }
    if ([settings respondsToSelector:@selector(setModes:)]) {
        [settings setModes:modes];
    }
    return settings;
}

int kuku_macos_update_virtual_display_hidpi(
    uint32_t displayId,
    uint32_t width,
    uint32_t height,
    uint32_t refreshRate,
    int hiDpi
) {
    if (displayId == 0) return -1;
    @autoreleasepool {
    Class modeCls = NSClassFromString(@"CGVirtualDisplayMode");
    Class settingsCls = NSClassFromString(@"CGVirtualDisplaySettings");
    if (!modeCls || !settingsCls) return -1;

    uint32_t w = width >= 800 ? (width & ~1u) : 1920;
    uint32_t h = height >= 600 ? (height & ~1u) : 1080;
    double hz = (refreshRate >= 30 && refreshRate <= 144) ? (double)refreshRate : 60.0;
    BOOL useHiDpi = (hiDpi != 0);
    uint32_t maxW = 2560;
    uint32_t maxH = 1440;
    kuku_compute_virtual_display_max_bounds(w, h, useHiDpi, &maxW, &maxH);

    // Snapshot pre-update mode table so we wait until WindowServer actually publishes the NEW table
    // instead of returning early on stale mode numbers from the previous `applySettings:` call.
    uint64_t prevTableHash = 1469598103934665603ULL;
    int prevModeCount = 0;
    {
        KukuMacDisplayModeInfo prevModes[256];
        int pc = kuku_macos_cgs_list_display_modes(displayId, prevModes, 256);
        if (pc > 0) {
            prevModeCount = pc;
            for (int i = 0; i < pc; i++) {
                prevTableHash = (prevTableHash ^ (uint64_t)(uint32_t)prevModes[i].mode_number) * 1099511628211ULL;
                prevTableHash = (prevTableHash ^ (uint64_t)prevModes[i].width) * 1099511628211ULL;
                prevTableHash = (prevTableHash ^ (uint64_t)prevModes[i].height) * 1099511628211ULL;
                prevTableHash = (prevTableHash ^ (uint64_t)prevModes[i].pixel_width) * 1099511628211ULL;
            }
        }
    }

    __block BOOL applied = NO;
    __block uint32_t effectiveMaxW = maxW;
    __block uint32_t effectiveMaxH = maxH;
    dispatch_sync(kuku_virtual_display_queue(), ^{
        @autoreleasepool {
            os_unfair_lock_lock(&gVirtualDisplayLock);
            id vdisp = gVirtualDisplays ? gVirtualDisplays[@(displayId)] : nil;
            NSValue *savedBounds = gVirtualDisplayMaxBounds ? gVirtualDisplayMaxBounds[@(displayId)] : nil;
            os_unfair_lock_unlock(&gVirtualDisplayLock);
            if (!vdisp) return;
            if (savedBounds) {
                NSSize sz = [savedBounds sizeValue];
                if (sz.width >= 800.0 && sz.height >= 600.0) {
                    effectiveMaxW = (uint32_t)llround(sz.width);
                    effectiveMaxH = (uint32_t)llround(sz.height);
                }
            }
            id settings = kuku_build_virtual_display_settings(modeCls, settingsCls, w, h, hz, useHiDpi, effectiveMaxW, effectiveMaxH, NO);
            if (settings && [vdisp respondsToSelector:@selector(applySettings:)]) {
                applied = [vdisp applySettings:settings];
            }
        }
    });
    if (applied) {
        // Flush SkyLight's per-process display-mode table immediately so `CGSGetNumberOfDisplayModes`
        // reflects the newly applied `CGVirtualDisplaySettings` instead of lagging one call behind.
        CGDisplayConfigRef flushCfg = NULL;
        if (CGBeginDisplayConfiguration(&flushCfg) == kCGErrorSuccess && flushCfg) {
            (void)CGCompleteDisplayConfiguration(flushCfg, kCGConfigureForAppOnly);
        }
        uint32_t expectW = (useHiDpi && (w * 2 > effectiveMaxW || h * 2 > effectiveMaxH) && (w / 2) >= 800 && (h / 2) >= 600)
            ? ((w / 2) & ~1u)
            : w;
        uint32_t expectH = (useHiDpi && (w * 2 > effectiveMaxW || h * 2 > effectiveMaxH) && (w / 2) >= 800 && (h / 2) >= 600)
            ? ((h / 2) & ~1u)
            : h;
        // Let WindowServer commit the newly submitted CGVirtualDisplaySettings before polling.
        struct timespec initWait = { 0, 40 * 1000 * 1000 };
        nanosleep(&initWait, NULL);
        for (int iter = 0; iter < 32; iter++) {
            BOOL anyMatchingDpi = NO;
            BOOL anyHiDpi = NO;
            BOOL exactTargetReady = NO;
            BOOL tableChanged = (prevModeCount == 0);
            CFArrayRef arr = (CFArrayRef)kuku_macos_copy_all_display_modes(displayId);
            if (arr != NULL) {
                CFIndex n = CFArrayGetCount(arr);
                for (CFIndex i = 0; i < n; i++) {
                    CGDisplayModeRef m = (CGDisplayModeRef)CFArrayGetValueAtIndex(arr, i);
                    if (m == NULL || !CGDisplayModeIsUsableForDesktopGUI(m)) {
                        continue;
                    }
                    size_t lw = CGDisplayModeGetWidth(m);
                    size_t lh = CGDisplayModeGetHeight(m);
                    if (lw == 0 || lh == 0) {
                        continue;
                    }
                    BOOL modeIsHiDpi = (CGDisplayModeGetPixelWidth(m) > lw) ? YES : NO;
                    if (modeIsHiDpi) {
                        anyHiDpi = YES;
                    }
                    if (modeIsHiDpi == useHiDpi) {
                        anyMatchingDpi = YES;
                        if (lw == (size_t)expectW && lh == (size_t)expectH) {
                            exactTargetReady = YES;
                        }
                    }
                }
                CFRelease(arr);
                tableChanged = YES;
            } else {
                KukuMacDisplayModeInfo cgsModes[256];
                int cgsCount = kuku_macos_cgs_list_display_modes(displayId, cgsModes, 256);
                uint64_t curHash = 1469598103934665603ULL;
                for (int i = 0; i < cgsCount; i++) {
                    curHash = (curHash ^ (uint64_t)(uint32_t)cgsModes[i].mode_number) * 1099511628211ULL;
                    curHash = (curHash ^ (uint64_t)cgsModes[i].width) * 1099511628211ULL;
                    curHash = (curHash ^ (uint64_t)cgsModes[i].height) * 1099511628211ULL;
                    curHash = (curHash ^ (uint64_t)cgsModes[i].pixel_width) * 1099511628211ULL;
                    BOOL modeIsHiDpi = (cgsModes[i].pixel_width > cgsModes[i].width) ? YES : NO;
                    if (modeIsHiDpi) {
                        anyHiDpi = YES;
                    }
                    if (modeIsHiDpi == useHiDpi) {
                        anyMatchingDpi = YES;
                        if (cgsModes[i].width == expectW && cgsModes[i].height == expectH) {
                            exactTargetReady = YES;
                        }
                    }
                }
                if (cgsCount != prevModeCount || curHash != prevTableHash) {
                    tableChanged = YES;
                }
            }
            BOOL ready = useHiDpi
                ? ((tableChanged && exactTargetReady) || (iter >= 16 && anyMatchingDpi))
                : ((tableChanged && exactTargetReady) || (iter >= 16 && anyMatchingDpi && !anyHiDpi));
            if (ready) {
                break;
            }
            if (!tableChanged && (iter == 6 || iter == 14)) {
                CGDisplayConfigRef flushCfg2 = NULL;
                if (CGBeginDisplayConfiguration(&flushCfg2) == kCGErrorSuccess && flushCfg2) {
                    (void)CGCompleteDisplayConfiguration(flushCfg2, kCGConfigureForAppOnly);
                }
            }
            struct timespec ts = { 0, 25 * 1000 * 1000 };
            nanosleep(&ts, NULL);
        }
        return 0;
    }
    return -2;
    }
}

int kuku_macos_force_virtual_display_mode(
    uint32_t displayId,
    uint32_t width,
    uint32_t height,
    uint32_t refreshRate,
    int hiDpi
) {
    if (displayId == 0) return -1;
    @autoreleasepool {
    Class modeCls = NSClassFromString(@"CGVirtualDisplayMode");
    Class settingsCls = NSClassFromString(@"CGVirtualDisplaySettings");
    if (!modeCls || !settingsCls) return -1;

    uint32_t w = width >= 800 ? (width & ~1u) : 1920;
    uint32_t h = height >= 600 ? (height & ~1u) : 1080;
    double hz = (refreshRate >= 30 && refreshRate <= 144) ? (double)refreshRate : 60.0;
    BOOL useHiDpi = (hiDpi != 0);
    uint32_t maxW = 3840;
    uint32_t maxH = 2160;
    kuku_compute_virtual_display_max_bounds(w, h, useHiDpi, &maxW, &maxH);

    __block BOOL foundDisplay = NO;
    __block BOOL applied = NO;
    __block uint32_t effectiveMaxW = maxW;
    __block uint32_t effectiveMaxH = maxH;
    dispatch_sync(kuku_virtual_display_queue(), ^{
        @autoreleasepool {
            os_unfair_lock_lock(&gVirtualDisplayLock);
            id vdisp = gVirtualDisplays ? gVirtualDisplays[@(displayId)] : nil;
            NSValue *savedBounds = gVirtualDisplayMaxBounds ? gVirtualDisplayMaxBounds[@(displayId)] : nil;
            os_unfair_lock_unlock(&gVirtualDisplayLock);
            if (!vdisp) return;
            foundDisplay = YES;
            if (savedBounds) {
                NSSize sz = [savedBounds sizeValue];
                if (sz.width >= 800.0 && sz.height >= 600.0) {
                    effectiveMaxW = (uint32_t)llround(sz.width);
                    effectiveMaxH = (uint32_t)llround(sz.height);
                }
            }
            id settings = kuku_build_virtual_display_settings(modeCls, settingsCls, w, h, hz, useHiDpi, effectiveMaxW, effectiveMaxH, YES);
            if (settings && [vdisp respondsToSelector:@selector(applySettings:)]) {
                applied = [vdisp applySettings:settings];
            }
        }
    });
    if (!foundDisplay) return -1;
    if (!applied) return -2;

    uint32_t expectW = (useHiDpi && (w * 2 > effectiveMaxW || h * 2 > effectiveMaxH) && (w / 2) >= 800 && (h / 2) >= 600)
        ? ((w / 2) & ~1u)
        : w;
    uint32_t expectH = (useHiDpi && (w * 2 > effectiveMaxW || h * 2 > effectiveMaxH) && (w / 2) >= 800 && (h / 2) >= 600)
        ? ((h / 2) & ~1u)
        : h;
    BOOL matched = NO;
    for (int iter = 0; iter < 16; iter++) {
        BOOL haveCur = NO;
        uint32_t lw = 0;
        uint32_t lh = 0;
        BOOL modeIsHiDpi = NO;
        CGDisplayModeRef curMode = CGDisplayCopyDisplayMode(displayId);
        if (curMode != NULL) {
            lw = (uint32_t)CGDisplayModeGetWidth(curMode);
            lh = (uint32_t)CGDisplayModeGetHeight(curMode);
            modeIsHiDpi = (CGDisplayModeGetPixelWidth(curMode) > lw) ? YES : NO;
            CGDisplayModeRelease(curMode);
            haveCur = YES;
        } else {
            KukuMacDisplayModeInfo cgsCur;
            if (kuku_macos_cgs_get_current_display_mode(displayId, &cgsCur) == 0) {
                lw = cgsCur.width;
                lh = cgsCur.height;
                modeIsHiDpi = (cgsCur.pixel_width > cgsCur.width) ? YES : NO;
                haveCur = YES;
            }
        }
        if (haveCur && lw == expectW && lh == expectH && (!useHiDpi || modeIsHiDpi == useHiDpi)) {
            matched = YES;
            break;
        }
        if (iter == 2) {
            // On macOS, `applySettings:` alone does not switch between same-aspect-ratio modes
            // (e.g. 1920x1080 -> 2560x1440); apply the exact live SkyLight mode number explicitly.
            KukuMacDisplayModeInfo cgsModes[256];
            int cgsCount = kuku_macos_cgs_list_display_modes(displayId, cgsModes, 256);
            int32_t bestNum = -1;
            for (int i = 0; i < cgsCount; i++) {
                BOOL mHi = (cgsModes[i].pixel_width > cgsModes[i].width) ? YES : NO;
                if (cgsModes[i].width == expectW && cgsModes[i].height == expectH && mHi == useHiDpi) {
                    bestNum = cgsModes[i].mode_number;
                    break;
                }
            }
            if (bestNum >= 0) {
                (void)kuku_macos_cgs_set_display_mode(displayId, bestNum, kCGConfigureForAppOnly);
            }
        }
        struct timespec ts = { 0, 25 * 1000 * 1000 };
        nanosleep(&ts, NULL);
    }
    if (matched) {
        kuku_macos_capture_notify_display_resized(displayId);
    }
    return 0;
    }
}

int kuku_macos_create_virtual_display(
    uint32_t width,
    uint32_t height,
    uint32_t refreshRate,
    int hiDpi,
    const char *customName,
    uint32_t *outDisplayId
) {
    if (outDisplayId) *outDisplayId = 0;
    @autoreleasepool {
    Class descCls = NSClassFromString(@"CGVirtualDisplayDescriptor");
    Class modeCls = NSClassFromString(@"CGVirtualDisplayMode");
    Class settingsCls = NSClassFromString(@"CGVirtualDisplaySettings");
    Class dispCls = NSClassFromString(@"CGVirtualDisplay");
    if (!descCls || !modeCls || !settingsCls || !dispCls) {
        return -1;
    }

    os_unfair_lock_lock(&gVirtualDisplayLock);
    NSUInteger curCount = gVirtualDisplays ? gVirtualDisplays.count : 0;
    os_unfair_lock_unlock(&gVirtualDisplayLock);
    if (curCount >= 4) {
        return -2;
    }

    uint32_t w = width >= 800 ? (width & ~1u) : 1920;
    uint32_t h = height >= 600 ? (height & ~1u) : 1080;
    double hz = (refreshRate >= 30 && refreshRate <= 144) ? (double)refreshRate : 60.0;
    BOOL useHiDpi = (hiDpi != 0);
    NSString *dispName = (customName && customName[0] != '\0')
        ? [NSString stringWithUTF8String:customName]
        : [NSString stringWithFormat:@"KuKu Virtual Display %lu", (unsigned long)(curCount + 1)];

    __block uint32_t createdId = 0;
    void (^createBlock)(void) = ^{
        @autoreleasepool {
            os_unfair_lock_lock(&gVirtualDisplayLock);
            uint32_t serial = gNextVirtualSerial++;
            os_unfair_lock_unlock(&gVirtualDisplayLock);

            id desc = [[descCls alloc] init];
            if (!desc) return;
            if ([desc respondsToSelector:@selector(setName:)]) {
                [desc setValue:dispName forKey:@"name"];
            }
            // Size `CGVirtualDisplayDescriptor` backing capability to the requested display tier
            // (<=2560x1440 for 1080p/2K, <=3840x2160 for 4K/1080p-HiDPI) instead of unconditional 6K.
            uint32_t maxW = 2560;
            uint32_t maxH = 1440;
            kuku_compute_virtual_display_max_bounds(w, h, useHiDpi, &maxW, &maxH);
            if ([desc respondsToSelector:@selector(setMaxPixelsWide:)]) [desc setMaxPixelsWide:maxW];
            if ([desc respondsToSelector:@selector(setMaxPixelsHigh:)]) [desc setMaxPixelsHigh:maxH];
            if ([desc respondsToSelector:@selector(setSizeInMillimeters:)]) {
                [desc setSizeInMillimeters:CGSizeMake(600.0, 338.0)];
            }
            if ([desc respondsToSelector:@selector(setRedPrimary:)]) [desc setRedPrimary:CGPointMake(0.64, 0.33)];
            if ([desc respondsToSelector:@selector(setGreenPrimary:)]) [desc setGreenPrimary:CGPointMake(0.30, 0.60)];
            if ([desc respondsToSelector:@selector(setBluePrimary:)]) [desc setBluePrimary:CGPointMake(0.15, 0.06)];
            if ([desc respondsToSelector:@selector(setWhitePoint:)]) [desc setWhitePoint:CGPointMake(0.3127, 0.3290)];
            if ([desc respondsToSelector:@selector(setVendorID:)]) [desc setVendorID:0x4B55];
            if ([desc respondsToSelector:@selector(setProductID:)]) [desc setProductID:(0x5600 + serial)];
            if ([desc respondsToSelector:@selector(setSerialNum:)]) [desc setSerialNum:serial];
            // CoreGraphics / WindowServer requires `dispatch_get_main_queue()` on
            // `CGVirtualDisplayDescriptor.queue`; using a custom serial or global queue causes
            // `CGDisplayCopyAllDisplayModes()` to return NULL forever on macOS!
            dispatch_queue_t vdQueue = dispatch_get_main_queue();
            if ([desc respondsToSelector:@selector(setQueue:)]) {
                [desc setQueue:vdQueue];
            } else if ([desc respondsToSelector:@selector(setDispatchQueue:)]) {
                [desc setDispatchQueue:vdQueue];
            }

            id settings = kuku_build_virtual_display_settings(modeCls, settingsCls, w, h, hz, useHiDpi, maxW, maxH, NO);

            id vdisp = [[dispCls alloc] initWithDescriptor:desc];
            if (!vdisp) return;
            if (settings && [vdisp respondsToSelector:@selector(applySettings:)]) {
                [vdisp applySettings:settings];
            }
            uint32_t did = [vdisp respondsToSelector:@selector(displayID)] ? [vdisp displayID] : 0;
            if (did != 0) {
                os_unfair_lock_lock(&gVirtualDisplayLock);
                if (!gVirtualDisplays) {
                    gVirtualDisplays = [[NSMutableDictionary alloc] init];
                }
                if (!gVirtualDisplayMaxBounds) {
                    gVirtualDisplayMaxBounds = [[NSMutableDictionary alloc] init];
                }
                gVirtualDisplays[@(did)] = vdisp;
                gVirtualDisplayMaxBounds[@(did)] = [NSValue valueWithSize:NSMakeSize((CGFloat)maxW, (CGFloat)maxH)];
                os_unfair_lock_unlock(&gVirtualDisplayLock);
                createdId = did;
            }
        }
    };

    dispatch_sync(kuku_virtual_display_queue(), createBlock);

    if (createdId == 0) {
        return -3;
    }

    // Wait up to 500ms for WindowServer to activate the new CGDirectDisplayID in CGGetActiveDisplayList
    BOOL online = NO;
    for (int i = 0; i < 20; i++) {
        uint32_t activeIds[16] = {0};
        uint32_t count = 0;
        if (CGGetActiveDisplayList(16, activeIds, &count) == kCGErrorSuccess) {
            for (uint32_t j = 0; j < count; j++) {
                if (activeIds[j] == createdId) {
                    online = YES;
                    break;
                }
            }
            if (online) break;
        }
        if (i == 0 || i == 8) {
            (void)kuku_macos_wake_display();
        }
        struct timespec ts = { 0, 25 * 1000 * 1000 };
        nanosleep(&ts, NULL);
    }

    // Confirm ScreenCaptureKit shareable content enumerates the new virtual display before returning
    BOOL sckSeen = NO;
    if (kuku_macos_preflight_screen_capture()) {
        for (int attempt = 0; attempt < 4; attempt++) {
            __block BOOL foundAttempt = NO;
            dispatch_semaphore_t sckSem = dispatch_semaphore_create(0);
            [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                       onScreenWindowsOnly:NO
                                                         completionHandler:^(SCShareableContent * _Nullable content, NSError * _Nullable error) {
                if (!error && content) {
                    for (SCDisplay *d in content.displays) {
                        if (d.displayID == createdId) {
                            foundAttempt = YES;
                            break;
                        }
                    }
                }
                dispatch_semaphore_signal(sckSem);
            }];
            dispatch_semaphore_wait(sckSem, dispatch_time(DISPATCH_TIME_NOW, 350LL * 1000 * 1000));
            if (foundAttempt) {
                sckSeen = YES;
                break;
            }
            if (!online) {
                uint32_t activeIds[16] = {0};
                uint32_t count = 0;
                if (CGGetActiveDisplayList(16, activeIds, &count) == kCGErrorSuccess) {
                    for (uint32_t j = 0; j < count; j++) {
                        if (activeIds[j] == createdId) {
                            online = YES;
                            break;
                        }
                    }
                }
            }
            struct timespec ts = { 0, 40 * 1000 * 1000 };
            nanosleep(&ts, NULL);
        }
    }

    if (!online && !sckSeen) {
        dispatch_sync(kuku_virtual_display_queue(), ^{
            @autoreleasepool {
                os_unfair_lock_lock(&gVirtualDisplayLock);
                if (gVirtualDisplays) {
                    [gVirtualDisplays removeObjectForKey:@(createdId)];
                }
                if (gVirtualDisplayMaxBounds) {
                    [gVirtualDisplayMaxBounds removeObjectForKey:@(createdId)];
                }
                os_unfair_lock_unlock(&gVirtualDisplayLock);
            }
        });
        return -4;
    }

    kuku_macos_capture_notify_display_resized(0);

    if (outDisplayId) *outDisplayId = createdId;
    return 0;
    }
}

int kuku_macos_remove_virtual_display(uint32_t displayId) {
    @autoreleasepool {
        os_unfair_lock_lock(&gVirtualDisplayLock);
        BOOL isEmpty = (gVirtualDisplays == nil || gVirtualDisplays.count == 0);
        os_unfair_lock_unlock(&gVirtualDisplayLock);
        if (isEmpty) {
            return -1;
        }

        __block int removedCount = 0;
        uint32_t removedIdsBuf[16] = {0};
        uint32_t *removedIds = removedIdsBuf;
        __block uint32_t removedIdsCount = 0;
        dispatch_sync(kuku_virtual_display_queue(), ^{
            @autoreleasepool {
                os_unfair_lock_lock(&gVirtualDisplayLock);
                if (gVirtualDisplays) {
                    if (displayId == 0) {
                        removedCount = (int)gVirtualDisplays.count;
                        for (NSNumber *key in gVirtualDisplays) {
                            if (removedIdsCount < 16) {
                                removedIds[removedIdsCount++] = key.unsignedIntValue;
                            }
                        }
                        [gVirtualDisplays removeAllObjects];
                        [gVirtualDisplayMaxBounds removeAllObjects];
                    } else if (gVirtualDisplays[@(displayId)] != nil) {
                        removedIds[0] = displayId;
                        removedIdsCount = 1;
                        [gVirtualDisplays removeObjectForKey:@(displayId)];
                        [gVirtualDisplayMaxBounds removeObjectForKey:@(displayId)];
                        removedCount = 1;
                    }
                }
                os_unfair_lock_unlock(&gVirtualDisplayLock);
            }
        });
        if (removedCount > 0) {
            // Wait up to 600ms for WindowServer to remove torn-down CGDirectDisplayIDs from
            // CGGetActiveDisplayList so immediate list_monitors() calls never emit a ghost
            // is_virtual=false monitor.
            for (int i = 0; i < 24 && removedIdsCount > 0; i++) {
                uint32_t activeIds[16] = {0};
                uint32_t count = 0;
                BOOL anyRemaining = NO;
                if (CGGetActiveDisplayList(16, activeIds, &count) == kCGErrorSuccess) {
                    for (uint32_t r = 0; r < removedIdsCount && !anyRemaining; r++) {
                        uint32_t targetDid = removedIds[r];
                        for (uint32_t j = 0; j < count; j++) {
                            if (activeIds[j] == targetDid) {
                                anyRemaining = YES;
                                break;
                            }
                        }
                    }
                }
                if (!anyRemaining) {
                    break;
                }
                struct timespec ts = { 0, 25 * 1000 * 1000 };
                nanosleep(&ts, NULL);
            }
            kuku_macos_capture_notify_display_resized(0);
        }
        return removedCount > 0 ? 0 : -1;
    }
}

extern CFDictionaryRef CGSessionCopyCurrentDictionary(void) __attribute__((weak_import));

int kuku_macos_query_session_lock_state(int *outLoggedIn, int *outScreenLocked) {
    if (outLoggedIn) *outLoggedIn = 1;
    if (outScreenLocked) *outScreenLocked = 0;
    if (CGSessionCopyCurrentDictionary == NULL) {
        return 0;
    }
    CFDictionaryRef dict = CGSessionCopyCurrentDictionary();
    if (!dict) {
        if (outLoggedIn) *outLoggedIn = 0;
        return 0;
    }
    CFBooleanRef onConsole = (CFBooleanRef)CFDictionaryGetValue(dict, CFSTR("kCGSSessionOnConsoleKey"));
    if (onConsole && CFGetTypeID(onConsole) == CFBooleanGetTypeID()) {
        if (!CFBooleanGetValue(onConsole) && outLoggedIn) {
            *outLoggedIn = 0;
        }
    }
    CFBooleanRef locked = (CFBooleanRef)CFDictionaryGetValue(dict, CFSTR("CGSSessionScreenIsLocked"));
    if (locked && CFGetTypeID(locked) == CFBooleanGetTypeID()) {
        if (CFBooleanGetValue(locked) && outScreenLocked) {
            *outScreenLocked = 1;
        }
    }
    CFRelease(dict);
    return 0;
}

/// Read-only probe verifying whether macOS lockscreen / loginwindow owns the top display layer
/// and ensuring no non-loginwindow application currently holds Accessibility focus.
int kuku_macos_probe_lockscreen_owner(int *outIsLoginWindowTop, int *outHasNonLoginWindowAxFocus) {
    if (outIsLoginWindowTop) *outIsLoginWindowTop = 0;
    if (outHasNonLoginWindowAxFocus) *outHasNonLoginWindowAxFocus = 0;
    @autoreleasepool {
        CFArrayRef winList = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID
        );
        if (winList) {
            CFIndex count = CFArrayGetCount(winList);
            for (CFIndex i = 0; i < count; i++) {
                CFDictionaryRef info = (CFDictionaryRef)CFArrayGetValueAtIndex(winList, i);
                if (!info || CFGetTypeID(info) != CFDictionaryGetTypeID()) continue;
                CFNumberRef layerNum = (CFNumberRef)CFDictionaryGetValue(info, kCGWindowLayer);
                int layer = 0;
                if (layerNum && CFGetTypeID(layerNum) == CFNumberGetTypeID()) {
                    CFNumberGetValue(layerNum, kCFNumberIntType, &layer);
                }
                CFStringRef owner = (CFStringRef)CFDictionaryGetValue(info, kCGWindowOwnerName);
                if (!owner || CFGetTypeID(owner) != CFStringGetTypeID()) continue;
                NSString *ownerName = (__bridge NSString *)owner;
                BOOL isLockOwner =
                    [ownerName isEqualToString:@"loginwindow"] ||
                    [ownerName isEqualToString:@"ScreenSaverEngine"] ||
                    [ownerName isEqualToString:@"LockScreen"];
                if (isLockOwner && layer >= 100) {
                    if (outIsLoginWindowTop) *outIsLoginWindowTop = 1;
                    break;
                }
            }
            CFRelease(winList);
        }

        AXUIElementRef sys = AXUIElementCreateSystemWide();
        if (sys) {
            AXUIElementSetMessagingTimeout(sys, 0.08f);
            CFTypeRef focusedApp = NULL;
            if (AXUIElementCopyAttributeValue(sys, kAXFocusedApplicationAttribute, &focusedApp) == kAXErrorSuccess && focusedApp) {
                if (CFGetTypeID(focusedApp) == AXUIElementGetTypeID()) {
                    pid_t fpid = 0;
                    if (AXUIElementGetPid((AXUIElementRef)focusedApp, &fpid) == kAXErrorSuccess && fpid > 0) {
                        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:fpid];
                        NSString *bid = app.bundleIdentifier ?: @"";
                        BOOL isAllowed =
                            [bid isEqualToString:@"com.apple.loginwindow"] ||
                            [bid isEqualToString:@"com.apple.ScreenSaver.Engine"] ||
                            [bid isEqualToString:@"com.apple.LockScreen"];
                        if (bid.length > 0 && !isAllowed && outHasNonLoginWindowAxFocus) {
                            *outHasNonLoginWindowAxFocus = 1;
                        }
                    }
                }
                CFRelease(focusedApp);
            }
            CFRelease(sys);
        }
    }
    return 0;
}

static NSString *kuku_ax_copy_string(AXUIElementRef el, CFStringRef attr, NSUInteger maxChars) {
    CFTypeRef val = NULL;
    if (AXUIElementCopyAttributeValue(el, attr, &val) != kAXErrorSuccess || !val) {
        return @"";
    }
    NSString *out = @"";
    if (CFGetTypeID(val) == CFStringGetTypeID()) {
        NSString *s = (__bridge NSString *)val;
        if (s.length > maxChars) {
            out = [[s substringToIndex:maxChars] copy];
        } else {
            out = [s copy];
        }
    } else if (CFGetTypeID(val) == CFNumberGetTypeID()) {
        out = [(__bridge NSNumber *)val stringValue] ?: @"";
    }
    CFRelease(val);
    return out;
}

static BOOL kuku_ax_copy_bool(AXUIElementRef el, CFStringRef attr, BOOL defaultVal) {
    CFTypeRef val = NULL;
    if (AXUIElementCopyAttributeValue(el, attr, &val) != kAXErrorSuccess || !val) {
        return defaultVal;
    }
    BOOL res = defaultVal;
    if (CFGetTypeID(val) == CFBooleanGetTypeID()) {
        res = CFBooleanGetValue((CFBooleanRef)val) ? YES : NO;
    }
    CFRelease(val);
    return res;
}

static BOOL kuku_ax_copy_frame(AXUIElementRef el, CGRect *outRect) {
    CFTypeRef posRef = NULL;
    CFTypeRef sizeRef = NULL;
    CGPoint pt = CGPointZero;
    CGSize sz = CGSizeZero;
    BOOL okPos = (AXUIElementCopyAttributeValue(el, kAXPositionAttribute, &posRef) == kAXErrorSuccess && posRef);
    BOOL okSize = (AXUIElementCopyAttributeValue(el, kAXSizeAttribute, &sizeRef) == kAXErrorSuccess && sizeRef);
    if (okPos && CFGetTypeID(posRef) == AXValueGetTypeID()) {
        AXValueGetValue((AXValueRef)posRef, kAXValueCGPointType, &pt);
    } else {
        okPos = NO;
    }
    if (okSize && CFGetTypeID(sizeRef) == AXValueGetTypeID()) {
        AXValueGetValue((AXValueRef)sizeRef, kAXValueCGSizeType, &sz);
    } else {
        okSize = NO;
    }
    if (posRef) CFRelease(posRef);
    if (sizeRef) CFRelease(sizeRef);
    if (!okPos || !okSize) {
        return NO;
    }
    *outRect = CGRectMake(pt.x, pt.y, sz.width, sz.height);
    return YES;
}

static BOOL kuku_ax_role_is_clickable(NSString *role) {
    static NSSet<NSString *> *sRoles = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        sRoles = [NSSet setWithArray:@[
            @"AXButton", @"AXLink", @"AXMenuItem", @"AXMenuBarItem",
            @"AXPopUpButton", @"AXCheckBox", @"AXRadioButton", @"AXTab",
            @"AXTextField", @"AXSecureTextField", @"AXTextArea", @"AXComboBox",
            @"AXSlider", @"AXDisclosureTriangle", @"AXCell", @"AXRow"
        ]];
    });
    return role != nil && [sRoles containsObject:role];
}

static void kuku_ax_walk_element(
    AXUIElementRef el,
    uint8_t depth,
    uint8_t maxDepth,
    uint16_t maxNodes,
    BOOL clickableOnly,
    int32_t monOriginX,
    int32_t monOriginY,
    uint32_t monW,
    uint32_t monH,
    NSMutableArray<NSDictionary *> *nodes,
    BOOL *outTruncated
) {
    if (!el || *outTruncated) return;
    if (nodes.count >= (NSUInteger)maxNodes) {
        *outTruncated = YES;
        return;
    }
    AXUIElementSetMessagingTimeout(el, 0.12f);

    NSString *role = kuku_ax_copy_string(el, kAXRoleAttribute, 48);
    if (role.length == 0) role = @"AXElement";
    NSString *subrole = kuku_ax_copy_string(el, kAXSubroleAttribute, 48);
    BOOL isSecure = [role isEqualToString:@"AXSecureTextField"] || [subrole isEqualToString:@"AXSecureTextField"];

    NSString *title = kuku_ax_copy_string(el, kAXTitleAttribute, 160);
    if (title.length == 0) {
        title = kuku_ax_copy_string(el, kAXDescriptionAttribute, 160);
    }
    NSString *valStr = isSecure ? @"[REDACTED]" : kuku_ax_copy_string(el, kAXValueAttribute, 160);
    BOOL enabled = kuku_ax_copy_bool(el, kAXEnabledAttribute, YES);
    BOOL focused = kuku_ax_copy_bool(el, kAXFocusedAttribute, NO);
    BOOL clickable = kuku_ax_role_is_clickable(role);

    CGRect frame = CGRectZero;
    BOOL hasFrame = kuku_ax_copy_frame(el, &frame);
    if (hasFrame && frame.size.width >= 2.0 && frame.size.height >= 2.0) {
        int32_t lx = (int32_t)llround(frame.origin.x) - monOriginX;
        int32_t ly = (int32_t)llround(frame.origin.y) - monOriginY;
        int32_t lw = (int32_t)llround(frame.size.width);
        int32_t lh = (int32_t)llround(frame.size.height);
        BOOL intersects = (lx + lw > 0) && (ly + lh > 0) && (lx < (int32_t)monW) && (ly < (int32_t)monH);
        BOOL keep = intersects && (!clickableOnly || clickable || title.length > 0 || isSecure);
        if (keep) {
            NSString *nodeId = [NSString stringWithFormat:@"ax_%lu", (unsigned long)nodes.count];
            [nodes addObject:@{
                @"id": nodeId,
                @"role": role,
                @"title": title ?: @"",
                @"value": valStr ?: @"",
                @"bounds": @[@(lx), @(ly), @(lw), @(lh)],
                @"enabled": enabled ? @YES : @NO,
                @"focused": focused ? @YES : @NO,
                @"clickable": clickable ? @YES : @NO,
                @"depth": @(depth)
            }];
            if (nodes.count >= (NSUInteger)maxNodes) {
                *outTruncated = YES;
                return;
            }
        }
    }

    if (depth >= maxDepth) {
        return;
    }

    CFTypeRef childrenRef = NULL;
    if (AXUIElementCopyAttributeValue(el, kAXChildrenAttribute, &childrenRef) == kAXErrorSuccess && childrenRef) {
        if (CFGetTypeID(childrenRef) == CFArrayGetTypeID()) {
            CFArrayRef arr = (CFArrayRef)childrenRef;
            CFIndex cnt = CFArrayGetCount(arr);
            CFIndex cap = cnt > 96 ? 96 : cnt;
            for (CFIndex i = 0; i < cap; i++) {
                if (*outTruncated) break;
                AXUIElementRef child = (AXUIElementRef)CFArrayGetValueAtIndex(arr, i);
                if (child && CFGetTypeID(child) == AXUIElementGetTypeID()) {
                    kuku_ax_walk_element(
                        child,
                        depth + 1,
                        maxDepth,
                        maxNodes,
                        clickableOnly,
                        monOriginX,
                        monOriginY,
                        monW,
                        monH,
                        nodes,
                        outTruncated
                    );
                }
            }
            if (cnt > cap) {
                *outTruncated = YES;
            }
        }
        CFRelease(childrenRef);
    }
}

char *kuku_macos_inspect_ui_tree_json(
    int32_t monOriginX,
    int32_t monOriginY,
    uint32_t monW,
    uint32_t monH,
    uint8_t maxDepth,
    uint16_t maxNodes,
    uint8_t clickableOnly
) {
    if (!AXIsProcessTrusted()) {
        return NULL;
    }
    @autoreleasepool {
        NSMutableArray<NSDictionary *> *nodes = [NSMutableArray arrayWithCapacity:64];
        BOOL truncated = NO;
        NSString *rootTitle = @"macOS Desktop";

        NSRunningApplication *frontApp = [[NSWorkspace sharedWorkspace] frontmostApplication];
        AXUIElementRef appEl = NULL;
        if (frontApp && frontApp.processIdentifier > 0) {
            if (frontApp.localizedName.length > 0) {
                rootTitle = frontApp.localizedName;
            }
            appEl = AXUIElementCreateApplication(frontApp.processIdentifier);
        } else {
            AXUIElementRef sys = AXUIElementCreateSystemWide();
            if (sys) {
                AXUIElementSetMessagingTimeout(sys, 0.15f);
                CFTypeRef focusedApp = NULL;
                if (AXUIElementCopyAttributeValue(sys, kAXFocusedApplicationAttribute, &focusedApp) == kAXErrorSuccess && focusedApp) {
                    if (CFGetTypeID(focusedApp) == AXUIElementGetTypeID()) {
                        appEl = (AXUIElementRef)focusedApp;
                    } else {
                        CFRelease(focusedApp);
                    }
                }
                CFRelease(sys);
            }
        }

        if (appEl) {
            AXUIElementSetMessagingTimeout(appEl, 0.15f);
            CFTypeRef focusedWin = NULL;
            if (AXUIElementCopyAttributeValue(appEl, kAXFocusedWindowAttribute, &focusedWin) == kAXErrorSuccess && focusedWin) {
                if (CFGetTypeID(focusedWin) == AXUIElementGetTypeID()) {
                    NSString *wt = kuku_ax_copy_string((AXUIElementRef)focusedWin, kAXTitleAttribute, 160);
                    if (wt.length > 0) {
                        rootTitle = [NSString stringWithFormat:@"%@ — %@", rootTitle, wt];
                    }
                    kuku_ax_walk_element(
                        (AXUIElementRef)focusedWin,
                        0,
                        maxDepth,
                        maxNodes,
                        clickableOnly != 0,
                        monOriginX,
                        monOriginY,
                        monW,
                        monH,
                        nodes,
                        &truncated
                    );
                }
                CFRelease(focusedWin);
            }
            if (nodes.count == 0) {
                CFTypeRef winsRef = NULL;
                if (AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute, &winsRef) == kAXErrorSuccess && winsRef) {
                    if (CFGetTypeID(winsRef) == CFArrayGetTypeID()) {
                        CFArrayRef warr = (CFArrayRef)winsRef;
                        CFIndex wcnt = CFArrayGetCount(warr);
                        for (CFIndex i = 0; i < wcnt && !truncated; i++) {
                            AXUIElementRef w = (AXUIElementRef)CFArrayGetValueAtIndex(warr, i);
                            if (w && CFGetTypeID(w) == AXUIElementGetTypeID()) {
                                kuku_ax_walk_element(
                                    w,
                                    0,
                                    maxDepth,
                                    maxNodes,
                                    clickableOnly != 0,
                                    monOriginX,
                                    monOriginY,
                                    monW,
                                    monH,
                                    nodes,
                                    &truncated
                                );
                            }
                        }
                    }
                    CFRelease(winsRef);
                }
            }
            CFRelease(appEl);
        }

        // Fallback to CoreGraphics visible window bounds when the focused app exposes no AX window tree.
        if (nodes.count == 0) {
            CFArrayRef winList = CGWindowListCopyWindowInfo(
                kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
                kCGNullWindowID
            );
            if (winList) {
                CFIndex count = CFArrayGetCount(winList);
                for (CFIndex i = 0; i < count; i++) {
                    if (nodes.count >= (NSUInteger)maxNodes) {
                        truncated = YES;
                        break;
                    }
                    NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(winList, i);
                    int layer = [info[(id)kCGWindowLayer] intValue];
                    if (layer != 0) continue;
                    NSDictionary *bdict = info[(id)kCGWindowBounds];
                    CGRect rect = CGRectZero;
                    if (!bdict || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bdict, &rect)) {
                        continue;
                    }
                    if (rect.size.width < 16.0 || rect.size.height < 16.0) continue;
                    int32_t lx = (int32_t)llround(rect.origin.x) - monOriginX;
                    int32_t ly = (int32_t)llround(rect.origin.y) - monOriginY;
                    int32_t lw = (int32_t)llround(rect.size.width);
                    int32_t lh = (int32_t)llround(rect.size.height);
                    if (lx + lw <= 0 || ly + lh <= 0 || lx >= (int32_t)monW || ly >= (int32_t)monH) {
                        continue;
                    }
                    NSString *owner = info[(id)kCGWindowOwnerName] ?: @"";
                    NSString *wname = info[(id)kCGWindowName] ?: @"";
                    NSString *label = wname.length > 0
                        ? [NSString stringWithFormat:@"%@ — %@", owner, wname]
                        : owner;
                    [nodes addObject:@{
                        @"id": [NSString stringWithFormat:@"win_%lu", (unsigned long)nodes.count],
                        @"role": @"AXWindow",
                        @"title": label ?: @"",
                        @"value": @"",
                        @"bounds": @[@(lx), @(ly), @(lw), @(lh)],
                        @"enabled": @YES,
                        @"focused": (nodes.count == 0) ? @YES : @NO,
                        @"clickable": @YES,
                        @"depth": @0
                    }];
                }
                CFRelease(winList);
            }
        }

        NSDictionary *payload = @{
            @"root_window": rootTitle ?: @"macOS Desktop",
            @"truncated": truncated ? @YES : @NO,
            @"nodes": nodes
        };
        NSData *jsonData = [NSJSONSerialization dataWithJSONObject:payload options:0 error:nil];
        if (!jsonData || jsonData.length == 0) {
            return NULL;
        }
        char *buf = (char *)malloc(jsonData.length + 1);
        if (!buf) {
            return NULL;
        }
        memcpy(buf, jsonData.bytes, jsonData.length);
        buf[jsonData.length] = '\0';
        return buf;
    }
}

typedef uint32_t KukuCGSConnectionID;
typedef KukuCGSConnectionID (*KukuCGSMainConnectionIDFn)(void);
typedef CGError (*KukuCGSSetConnectionPropertyFn)(
    KukuCGSConnectionID cid,
    KukuCGSConnectionID targetCid,
    CFStringRef key,
    CFTypeRef value
);

static bool s_cursor_hidden_by_kuku = false;

static dispatch_queue_t kuku_cursor_cloak_queue(void) {
    static dispatch_queue_t q = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        dispatch_queue_attr_t attr = dispatch_queue_attr_make_with_autorelease_frequency(
            DISPATCH_QUEUE_SERIAL,
            DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM
        );
        q = dispatch_queue_create("com.kukuvm.cursorcloak", attr);
    });
    return q;
}

static void kuku_macos_enable_background_cursor_control(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        void *cgHandle = dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics", RTLD_LAZY);
        if (!cgHandle) {
            cgHandle = RTLD_DEFAULT;
        }
        KukuCGSMainConnectionIDFn mainConnFn =
            (KukuCGSMainConnectionIDFn)dlsym(cgHandle, "CGSMainConnectionID");
        KukuCGSSetConnectionPropertyFn setPropFn =
            (KukuCGSSetConnectionPropertyFn)dlsym(cgHandle, "CGSSetConnectionProperty");
        if (mainConnFn != NULL && setPropFn != NULL) {
            KukuCGSConnectionID cid = mainConnFn();
            if (cid != 0) {
                setPropFn(cid, cid, (__bridge CFStringRef)@"SetsCursorInBackground", kCFBooleanTrue);
            }
        }
    });
}

int kuku_macos_set_host_cursor_hidden(int hidden);

static void kuku_macos_cursor_cloak_atexit(void) {
    if (s_cursor_hidden_by_kuku) {
        (void)kuku_macos_set_host_cursor_hidden(0);
    }
}

int kuku_macos_set_host_cursor_hidden(int hidden) {
    static dispatch_once_t atexitOnce;
    dispatch_once(&atexitOnce, ^{
        atexit(kuku_macos_cursor_cloak_atexit);
    });

    __block int rc = 0;
    dispatch_sync(kuku_cursor_cloak_queue(), ^{
        @autoreleasepool {
            if (hidden != 0) {
                if (!s_cursor_hidden_by_kuku) {
                    kuku_macos_enable_background_cursor_control();
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
                    CGError err = CGDisplayHideCursor(kCGNullDirectDisplay);
#pragma clang diagnostic pop
                    if (err == kCGErrorSuccess) {
                        s_cursor_hidden_by_kuku = true;
                    } else {
                        rc = (int)err;
                    }
                }
            } else {
                if (s_cursor_hidden_by_kuku) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
                    CGError err = CGDisplayShowCursor(kCGNullDirectDisplay);
#pragma clang diagnostic pop
                    if (err == kCGErrorSuccess) {
                        s_cursor_hidden_by_kuku = false;
                    } else {
                        // Force-clear flag on cleanup even if CG returned an error so we never loop
                        s_cursor_hidden_by_kuku = false;
                        rc = (int)err;
                    }
                }
            }
        }
    });
    return rc;
}

static os_unfair_lock gPasteboardBundleCacheLock = OS_UNFAIR_LOCK_INIT;
static uint64_t gCachedPasteboardSeq = UINT64_MAX;
static BOOL gCachedPasteboardIncludeFiles = NO;
static char *gCachedPasteboardJson = NULL;
static pthread_mutex_t gPasteboardOpMutex = PTHREAD_MUTEX_INITIALIZER;

static void kuku_invalidate_pasteboard_cache(void) {
    os_unfair_lock_lock(&gPasteboardBundleCacheLock);
    gCachedPasteboardSeq = UINT64_MAX;
    gCachedPasteboardIncludeFiles = NO;
    if (gCachedPasteboardJson) {
        free(gCachedPasteboardJson);
        gCachedPasteboardJson = NULL;
    }
    os_unfair_lock_unlock(&gPasteboardBundleCacheLock);
}

static BOOL kuku_run_pasteboard_op_timeout_ms(uint64_t timeoutMs, void (^work)(void)) {
    if (!work) {
        return NO;
    }
    if ([NSThread isMainThread]) {
        @autoreleasepool {
            @try {
                work();
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
        return YES;
    }
    if (NSApp != nil && [NSApp isRunning]) {
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_main_queue(), ^{
            @autoreleasepool {
                @try {
                    work();
                } @catch (NSException *ex) {
                    (void)ex;
                }
            }
            dispatch_semaphore_signal(sem);
        });
        dispatch_time_t deadline = dispatch_time(
            DISPATCH_TIME_NOW,
            (int64_t)(timeoutMs * NSEC_PER_MSEC)
        );
        return dispatch_semaphore_wait(sem, deadline) == 0;
    }
    pthread_mutex_lock(&gPasteboardOpMutex);
    @autoreleasepool {
        @try {
            work();
        } @catch (NSException *ex) {
            (void)ex;
        }
    }
    pthread_mutex_unlock(&gPasteboardOpMutex);
    return YES;
}

uint64_t kuku_macos_clipboard_change_count(void) {
    @autoreleasepool {
        __block uint64_t seq = 0;
        kuku_run_pasteboard_op_timeout_ms(500, ^{
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            if (pb) {
                NSInteger cc = [pb changeCount];
                seq = (cc > 0) ? (uint64_t)cc : 0;
            }
        });
        return seq;
    }
}

char *kuku_macos_read_clipboard_bundle_json(int include_files) {
    @autoreleasepool {
        BOOL wantFiles = (include_files != 0);
        __block NSData *cachedJsonData = nil;
        __block NSInteger cc = 0;
        __block NSInteger ccAfter = -1;
        __block uint64_t seq = 0;
        __block BOOL isRemoteContinuity = NO;
        __block BOOL hasFiles = NO;
        __block NSArray *rawUrls = nil;
        __block NSString *rawText = nil;
        __block NSData *rawPngData = nil;
        __block NSData *rawTiffData = nil;

        BOOL ran = kuku_run_pasteboard_op_timeout_ms(1500, ^{
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            if (!pb) {
                return;
            }
            cc = [pb changeCount];
            seq = (cc >= 0) ? (uint64_t)cc : 0;

            os_unfair_lock_lock(&gPasteboardBundleCacheLock);
            if (seq != 0
                && seq == gCachedPasteboardSeq
                && gCachedPasteboardIncludeFiles == wantFiles
                && gCachedPasteboardJson != NULL) {
                size_t cachedLen = strlen(gCachedPasteboardJson);
                cachedJsonData = [NSData dataWithBytes:gCachedPasteboardJson length:cachedLen];
                os_unfair_lock_unlock(&gPasteboardBundleCacheLock);
                return;
            }
            os_unfair_lock_unlock(&gPasteboardBundleCacheLock);

            // Skip synchronous Universal Clipboard (Continuity Handoff) pulls during background reads
            // so periodic auto-clipboard checks never stall or pop "Pasting from iPhone..." banners.
            NSArray<NSPasteboardType> *types = [pb types];
            isRemoteContinuity = types && [types containsObject:@"com.apple.is-remote-clipboard"];

            // When `wantFiles == NO` (passive polling / opt-out), completely skip `NSFilenamesPboardType`
            // / `NSURL` file enumeration / `fileExistsAtPath:` so macOS never triggers Desktop/Documents/
            // Downloads TCC prompts, while still flagging `hasFiles` from `[pb types]` so callers know
            // the clipboard holds files rather than `"empty"`.
            if (!isRemoteContinuity && wantFiles) {
                NSDictionary *opts = @{ NSPasteboardURLReadingFileURLsOnlyKey : @YES };
                NSArray *urls = [pb readObjectsForClasses:@[[NSURL class]] options:opts];
                if (urls && urls.count > 0) {
                    rawUrls = [urls copy];
                }
            } else if (!isRemoteContinuity && !wantFiles && types &&
                       ([types containsObject:NSPasteboardTypeFileURL] ||
                        [types containsObject:@"NSFilenamesPboardType"])) {
                hasFiles = YES;
            }

            if (!isRemoteContinuity && !hasFiles && (!rawUrls || rawUrls.count == 0)) {
                NSString *s = [pb stringForType:NSPasteboardTypeString];
                if (!s) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
                    s = [pb stringForType:NSStringPboardType];
#pragma clang diagnostic pop
                }
                if (s && s.length > 0) {
                    rawText = [s copy];
                } else {
                    NSData *png = [pb dataForType:NSPasteboardTypePNG];
                    if (png && png.length >= 8 && png.length <= 16 * 1024 * 1024) {
                        rawPngData = [png copy];
                    } else {
                        NSData *tiff = [pb dataForType:NSPasteboardTypeTIFF];
                        if (tiff && tiff.length > 0 && tiff.length <= 32 * 1024 * 1024) {
                            rawTiffData = [tiff copy];
                        }
                    }
                }
            }
            ccAfter = [pb changeCount];
        });

        if (!ran) {
            return NULL;
        }
        if (cachedJsonData != nil) {
            char *dup = (char *)malloc(cachedJsonData.length + 1);
            if (!dup) {
                return NULL;
            }
            if (cachedJsonData.length > 0) {
                memcpy(dup, cachedJsonData.bytes, cachedJsonData.length);
            }
            dup[cachedJsonData.length] = '\0';
            return dup;
        }

        @try {
            NSMutableArray<NSString *> *paths = [NSMutableArray array];
            if (!isRemoteContinuity && wantFiles && rawUrls.count > 0) {
                NSMutableSet<NSString *> *seen = [NSMutableSet set];
                NSFileManager *fm = [NSFileManager defaultManager];
                for (id obj in rawUrls) {
                    if (![obj isKindOfClass:[NSURL class]]) continue;
                    NSURL *u = (NSURL *)obj;
                    if (![u isFileURL]) continue;
                    NSString *p = u.path;
                    if (p.length == 0 || [seen containsObject:p]) continue;
                    if (![fm fileExistsAtPath:p]) continue;
                    [seen addObject:p];
                    [paths addObject:p];
                    if (paths.count >= 64) break;
                }
            }

            NSString *text = @"";
            NSString *imagePngBase64 = @"";
            if (paths.count == 0 && !hasFiles && !isRemoteContinuity) {
                if (rawText.length > 0) {
                    if (rawText.length > 2 * 1024 * 1024) {
                        text = [rawText substringToIndex:(2 * 1024 * 1024)];
                    } else {
                        text = rawText;
                    }
                }
                if (text.length == 0) {
                    static const uint8_t kPngMagic[8] = { 0x89, 'P', 'N', 'G', 0x0D, 0x0A, 0x1A, 0x0A };
                    NSData *pngData = rawPngData;
                    if (pngData && pngData.length >= 8 && pngData.length <= 16 * 1024 * 1024) {
                        const uint8_t *bytes = (const uint8_t *)pngData.bytes;
                        if (memcmp(bytes, kPngMagic, 8) != 0) {
                            pngData = nil;
                        }
                    } else {
                        pngData = nil;
                    }
                    if (!pngData && rawTiffData && rawTiffData.length > 0 && rawTiffData.length <= 32 * 1024 * 1024) {
                        NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:rawTiffData];
                        if (rep &&
                            rep.pixelsWide > 0 && rep.pixelsWide <= 8192 &&
                            rep.pixelsHigh > 0 && rep.pixelsHigh <= 8192 &&
                            (uint64_t)rep.pixelsWide * (uint64_t)rep.pixelsHigh <= 16777216ULL) {
                            pngData = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
                        }
                    }
                    if (pngData && pngData.length >= 8 && pngData.length <= 16 * 1024 * 1024) {
                        const uint8_t *bytes = (const uint8_t *)pngData.bytes;
                        if (memcmp(bytes, kPngMagic, 8) == 0) {
                            imagePngBase64 = [pngData base64EncodedStringWithOptions:0] ?: @"";
                        }
                    }
                }
            }

            NSDictionary *payload = @{
                @"seq": @(seq),
                @"paths": paths,
                @"has_files": (hasFiles || paths.count > 0) ? @YES : @NO,
                @"text": text ?: @"",
                @"image_png_base64": imagePngBase64 ?: @""
            };
            NSData *jsonData = [NSJSONSerialization dataWithJSONObject:payload options:0 error:nil];
            if (!jsonData || jsonData.length == 0) {
                return NULL;
            }
            char *buf = (char *)malloc(jsonData.length + 1);
            if (!buf) {
                return NULL;
            }
            memcpy(buf, jsonData.bytes, jsonData.length);
            buf[jsonData.length] = '\0';

            if (!isRemoteContinuity && seq != 0 && ccAfter == cc) {
                os_unfair_lock_lock(&gPasteboardBundleCacheLock);
                if (gCachedPasteboardJson) {
                    free(gCachedPasteboardJson);
                    gCachedPasteboardJson = NULL;
                }
                char *cacheCopy = (char *)malloc(jsonData.length + 1);
                if (cacheCopy) {
                    memcpy(cacheCopy, buf, jsonData.length + 1);
                    gCachedPasteboardJson = cacheCopy;
                    gCachedPasteboardSeq = seq;
                    gCachedPasteboardIncludeFiles = wantFiles;
                }
                os_unfair_lock_unlock(&gPasteboardBundleCacheLock);
            }
            return buf;
        } @catch (NSException *ex) {
            (void)ex;
            return NULL;
        }
    }
}

int kuku_macos_write_clipboard_files(
    const char * const *paths,
    size_t count,
    uint64_t *out_seq
) {
    if (out_seq) *out_seq = 0;
    if (!paths || count == 0) {
        return -1;
    }
    @autoreleasepool {
        NSMutableArray<NSURL *> *urls = [NSMutableArray arrayWithCapacity:count];
        NSFileManager *fm = [NSFileManager defaultManager];
        for (size_t i = 0; i < count && urls.count < 64; i++) {
            const char *raw = paths[i];
            if (!raw || raw[0] == '\0') continue;
            NSString *nsPath = [NSString stringWithUTF8String:raw];
            if (nsPath.length == 0) continue;
            BOOL isDir = NO;
            if (![fm fileExistsAtPath:nsPath isDirectory:&isDir]) continue;
            NSURL *u = [NSURL fileURLWithPath:nsPath isDirectory:isDir];
            if (u) {
                [urls addObject:u];
            }
        }
        if (urls.count == 0) {
            return -2;
        }
        NSArray<NSURL *> *urlsCopy = [urls copy];
        __block BOOL ok = NO;
        __block NSInteger cc = 0;
        BOOL ran = kuku_run_pasteboard_op_timeout_ms(1500, ^{
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            if (!pb) return;
            [pb clearContents];
            ok = [pb writeObjects:urlsCopy];
            cc = [pb changeCount];
            kuku_invalidate_pasteboard_cache();
        });
        if (!ran) {
            return -4;
        }
        if (out_seq) *out_seq = (cc >= 0) ? (uint64_t)cc : 0;
        return ok ? 0 : -3;
    }
}

int32_t kuku_macos_write_clipboard_image(
    const uint8_t *png_bytes,
    size_t len,
    uint64_t *out_seq
) {
    if (out_seq) *out_seq = 0;
    if (!png_bytes || len < 8 || len > 4 * 1024 * 1024) {
        return -1;
    }
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:png_bytes length:len];
        if (!data) {
            return -2;
        }
        __block BOOL ok = NO;
        __block NSInteger cc = 0;
        BOOL ran = kuku_run_pasteboard_op_timeout_ms(1500, ^{
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            if (!pb) return;
            [pb clearContents];
            ok = [pb setData:data forType:NSPasteboardTypePNG];
            cc = [pb changeCount];
            kuku_invalidate_pasteboard_cache();
        });
        if (!ran) {
            return -4;
        }
        if (out_seq) *out_seq = (cc >= 0) ? (uint64_t)cc : 0;
        return ok ? 0 : -3;
    }
}

int kuku_macos_open_files_and_folders_privacy_settings(void) {
    @autoreleasepool {
        @try {
            NSURL *url = [NSURL URLWithString:
                @"x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"];
            if (!url) {
                return 0;
            }
            BOOL ok = [[NSWorkspace sharedWorkspace] openURL:url];
            return ok ? 1 : 0;
        } @catch (NSException *ex) {
            (void)ex;
            return 0;
        }
    }
}

static atomic_uint_fast64_t s_drag_pb_baseline_seq = 0;
static atomic_bool s_remote_left_btn_down = false;

void kuku_macos_notify_left_button_state(int pressed) {
    @autoreleasepool {
        if (pressed != 0) {
            __block NSInteger cc = 0;
            kuku_run_pasteboard_op_timeout_ms(100, ^{
                NSPasteboard *dragPb = [NSPasteboard pasteboardWithName:NSPasteboardNameDrag];
                cc = dragPb ? [dragPb changeCount] : 0;
            });
            atomic_store(&s_drag_pb_baseline_seq, (cc >= 0) ? (uint64_t)cc : 0);
            atomic_store(&s_remote_left_btn_down, true);
        } else {
            atomic_store(&s_remote_left_btn_down, false);
        }
    }
}

char *kuku_macos_read_active_drag_bundle_json(void) {
    @autoreleasepool {
        bool remote_down = atomic_load(&s_remote_left_btn_down);
        bool hw_down = CGEventSourceButtonState(
            kCGEventSourceStateCombinedSessionState,
            kCGMouseButtonLeft
        );
        if (!remote_down && !hw_down) {
            return NULL;
        }
        uint64_t baseline = atomic_load(&s_drag_pb_baseline_seq);
        __block uint64_t seq = 0;
        __block NSArray *rawUrls = nil;
        BOOL ran = kuku_run_pasteboard_op_timeout_ms(500, ^{
            NSPasteboard *dragPb = [NSPasteboard pasteboardWithName:NSPasteboardNameDrag];
            if (!dragPb) {
                return;
            }
            NSInteger cc = [dragPb changeCount];
            uint64_t curSeq = (cc >= 0) ? (uint64_t)cc : 0;
            if (curSeq == 0 || curSeq == baseline) {
                return;
            }
            seq = curSeq;
            NSDictionary *opts = @{ NSPasteboardURLReadingFileURLsOnlyKey : @YES };
            NSArray *urls = [dragPb readObjectsForClasses:@[[NSURL class]] options:opts];
            if (urls && urls.count > 0) {
                rawUrls = [urls copy];
            }
        });
        if (!ran || seq == 0 || !rawUrls || rawUrls.count == 0) {
            return NULL;
        }

        @try {
            NSMutableArray<NSString *> *paths = [NSMutableArray array];
            NSMutableSet<NSString *> *seen = [NSMutableSet set];
            NSFileManager *fm = [NSFileManager defaultManager];
            for (id obj in rawUrls) {
                if (![obj isKindOfClass:[NSURL class]]) continue;
                NSURL *u = (NSURL *)obj;
                if (![u isFileURL]) continue;
                NSString *p = u.path;
                if (p.length == 0 || [seen containsObject:p]) continue;
                if (![fm fileExistsAtPath:p]) continue;
                [seen addObject:p];
                [paths addObject:p];
                if (paths.count >= 64) break;
            }
            if (paths.count == 0) {
                return NULL;
            }

            NSDictionary *payload = @{
                @"seq": @(seq),
                @"paths": paths
            };
            NSData *jsonData = [NSJSONSerialization dataWithJSONObject:payload options:0 error:nil];
            if (!jsonData || jsonData.length == 0) {
                return NULL;
            }
            char *buf = (char *)malloc(jsonData.length + 1);
            if (!buf) {
                return NULL;
            }
            memcpy(buf, jsonData.bytes, jsonData.length);
            buf[jsonData.length] = '\0';
            return buf;
        } @catch (NSException *ex) {
            (void)ex;
            return NULL;
        }
    }
}

char *kuku_macos_resolve_drop_target_json(double qx, double qy) {
    @autoreleasepool {
        CGPoint pt = CGPointMake(qx, qy);
        CFArrayRef winList = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID
        );
        NSString *hitOwner = nil;
        CGRect hitBounds = CGRectZero;
        pid_t selfPid = getpid();

        if (winList) {
            CFIndex count = CFArrayGetCount(winList);
            for (CFIndex i = 0; i < count; i++) {
                NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(winList, i);
                if (![info isKindOfClass:[NSDictionary class]]) continue;
                NSNumber *layerNum = info[(__bridge NSString *)kCGWindowLayer];
                if (!layerNum || [layerNum intValue] != 0) continue;
                NSNumber *alphaNum = info[(__bridge NSString *)kCGWindowAlpha];
                if (alphaNum && [alphaNum doubleValue] < 0.05) continue;
                NSNumber *ownerPidNum = info[(__bridge NSString *)kCGWindowOwnerPID];
                if (ownerPidNum && [ownerPidNum intValue] == (int)selfPid) continue;
                NSDictionary *boundsDict = info[(__bridge NSString *)kCGWindowBounds];
                if (!boundsDict) continue;
                CGRect bounds = CGRectZero;
                if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)boundsDict, &bounds)) {
                    continue;
                }
                if (bounds.size.width < 40.0 || bounds.size.height < 40.0) continue;
                if (CGRectContainsPoint(bounds, pt)) {
                    hitOwner = info[(__bridge NSString *)kCGWindowOwnerName] ?: @"";
                    hitBounds = bounds;
                    break;
                }
            }
            CFRelease(winList);
        }

        NSString *kind = @"desktop";
        NSString *dir = @"";
        NSString *label = @"Desktop";
        BOOL preferPaste = NO;

        if (!hitOwner) {
            NSString *desk = [NSSearchPathForDirectoriesInDomains(NSDesktopDirectory, NSUserDomainMask, YES) firstObject];
            if (desk.length > 0) {
                dir = desk;
            }
        } else if ([hitOwner isEqualToString:@"Finder"]) {
            kind = @"finder";
            label = @"Finder";
        } else {
            kind = @"app_window";
            label = hitOwner;
            preferPaste = YES;
        }

        NSDictionary *payload = @{
            @"kind": kind,
            @"dir": dir,
            @"label": label,
            @"prefer_paste": preferPaste ? @YES : @NO,
            @"win_x": @((int)hitBounds.origin.x),
            @"win_y": @((int)hitBounds.origin.y),
            @"win_w": @((int)hitBounds.size.width),
            @"win_h": @((int)hitBounds.size.height)
        };
        NSData *jsonData = [NSJSONSerialization dataWithJSONObject:payload options:0 error:nil];
        if (!jsonData || jsonData.length == 0) {
            return NULL;
        }
        char *buf = (char *)malloc(jsonData.length + 1);
        if (!buf) {
            return NULL;
        }
        memcpy(buf, jsonData.bytes, jsonData.length);
        buf[jsonData.length] = '\0';
        return buf;
    }
}

@interface KukuMacOutboundDragSource : NSObject <NSDraggingSource>
@end

@implementation KukuMacOutboundDragSource
- (NSDragOperation)draggingSession:(NSDraggingSession *)session
    sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    (void)session;
    (void)context;
    return NSDragOperationCopy;
}
@end

static KukuMacOutboundDragSource *kuku_shared_outbound_drag_source(void) {
    static KukuMacOutboundDragSource *s_src = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        s_src = [[KukuMacOutboundDragSource alloc] init];
    });
    return s_src;
}

static NSWindow *kuku_mac_find_live_window_on_main(uintptr_t ns_window_ptr);

int kuku_macos_start_outbound_file_drag(
    void *ns_window_ptr,
    const char * const *paths,
    size_t count
) {
    if (!ns_window_ptr || !paths || count == 0) {
        return -1;
    }
    __block int result = -2;
    void (^dragWork)(void) = ^{
        @autoreleasepool {
            NSWindow *win = kuku_mac_find_live_window_on_main((uintptr_t)ns_window_ptr);
            NSView *view = win ? [win contentView] : nil;
            if (!win || !view) {
                result = -2;
                return;
            }
            NSPoint locInWin = [win mouseLocationOutsideOfEventStream];
            NSPoint locInView = [view convertPoint:locInWin fromView:nil];
            NSMutableArray<NSDraggingItem *> *items = [NSMutableArray arrayWithCapacity:count];
            NSFileManager *fm = [NSFileManager defaultManager];
            NSWorkspace *ws = [NSWorkspace sharedWorkspace];

            for (size_t i = 0; i < count && items.count < 64; i++) {
                const char *raw = paths[i];
                if (!raw || raw[0] == '\0') continue;
                NSString *nsPath = [NSString stringWithUTF8String:raw];
                if (nsPath.length == 0) continue;
                BOOL isDir = NO;
                if (![fm fileExistsAtPath:nsPath isDirectory:&isDir]) continue;
                NSURL *fileUrl = [NSURL fileURLWithPath:nsPath isDirectory:isDir];
                if (!fileUrl) continue;

                NSDraggingItem *dragItem = [[NSDraggingItem alloc] initWithPasteboardWriter:fileUrl];
                NSImage *icon = [ws iconForFile:nsPath];
                NSSize iconSize = NSMakeSize(36.0, 36.0);
                CGFloat offset = (CGFloat)(items.count * 6);
                NSRect frame = NSMakeRect(
                    locInView.x - 18.0 + offset,
                    locInView.y - 18.0 - offset,
                    iconSize.width,
                    iconSize.height
                );
                [dragItem setDraggingFrame:frame contents:icon];
                [items addObject:dragItem];
            }
            if (items.count == 0) {
                result = -3;
                return;
            }

            NSEvent *curEv = [win currentEvent];
            NSEvent *dragEv = nil;
            if (curEv && curEv.window == win &&
                (curEv.type == NSEventTypeLeftMouseDown || curEv.type == NSEventTypeLeftMouseDragged)) {
                dragEv = curEv;
            } else {
                dragEv = [NSEvent mouseEventWithType:NSEventTypeLeftMouseDown
                                            location:locInWin
                                       modifierFlags:0
                                           timestamp:[NSProcessInfo processInfo].systemUptime
                                        windowNumber:win.windowNumber
                                             context:nil
                                         eventNumber:0
                                          clickCount:1
                                            pressure:1.0f];
            }
            if (!dragEv) {
                result = -4;
                return;
            }

            [view beginDraggingSessionWithItems:items
                                          event:dragEv
                                         source:kuku_shared_outbound_drag_source()];
            result = 0;
        }
    };
    if ([NSThread isMainThread]) {
        dragWork();
    } else {
        dispatch_sync(dispatch_get_main_queue(), dragWork);
    }
    return result;
}

// ============================================================================
// Controller-Side Native Trackpad Gesture & Apple Magic Keyboard Hook
// (`system_key_hook.rs` macOS backend — zero idle overhead, zero self-loopback)
// ============================================================================

#include <pthread.h>
#include <stdatomic.h>

typedef int (*KukuMacKeyHookCallback)(
    uintptr_t ns_window_ptr,
    uint16_t mac_keycode,
    int is_down,
    int is_repeat,
    uint64_t cg_modifier_flags,
    int from_cgevent_tap
);

typedef void (*KukuMacMediaKeyHookCallback)(
    uintptr_t ns_window_ptr,
    int nx_key_type,
    int is_down
);

typedef void (*KukuMacTrackpadHookCallback)(
    uintptr_t ns_window_ptr,
    uint8_t kind,
    uint8_t phase_or_flags,
    float value,
    float aux_value,
    int alt_held,
    double client_x,
    double client_y
);

#define KUKU_MAC_MAX_ARMED_WINDOWS 16

typedef struct {
    uintptr_t win_ptr;
    int sys_keys;
    int trackpad;
} KukuMacArmedWindowSlot;

static os_unfair_lock gMacHookTableLock = OS_UNFAIR_LOCK_INIT;
static KukuMacArmedWindowSlot gMacArmedWindows[KUKU_MAC_MAX_ARMED_WINDOWS];
static _Atomic(int) gMacSysKeyArmedCount = 0;
static _Atomic(int) gMacTrackpadArmedCount = 0;
static _Atomic(int) gMacAppIsActive = 0;
static _Atomic(uintptr_t) gMacKeyWindowPtr = 0;
static _Atomic(uintptr_t) gMacLastSysKeyWindowPtr = 0;
static _Atomic(int) gMacCgTapActive = 0;

static _Atomic(KukuMacKeyHookCallback) gMacKeyCb = NULL;
static _Atomic(KukuMacMediaKeyHookCallback) gMacMediaCb = NULL;
static _Atomic(KukuMacTrackpadHookCallback) gMacTrackpadCb = NULL;

static id gMacLocalEventMonitor = nil;
static id gMacDidBecomeActiveObs = nil;
static id gMacDidResignActiveObs = nil;
static id gMacWinDidBecomeKeyObs = nil;
static id gMacWinDidResignKeyObs = nil;

static CFMachPortRef gMacCgEventTap = NULL;
static CFRunLoopRef gMacCgTapRunLoop = NULL;
static pthread_mutex_t gMacCgTapThreadMutex = PTHREAD_MUTEX_INITIALIZER;
static int gMacCgTapThreadStarted = 0;

// Multi-finger (3/4-finger) indirect NSTouch gesture recognizer state (main thread only)
typedef struct {
    uintptr_t identity_hash;
    double start_x;
    double start_y;
    double cur_x;
    double cur_y;
} KukuIndirectTouchTrack;

#define KUKU_MAX_INDIRECT_TOUCHES 8
static KukuIndirectTouchTrack gIndirectTouches[KUKU_MAX_INDIRECT_TOUCHES];
static int gIndirectTouchCount = 0;
static int gIndirectPeakFingers = 0;
static BOOL gIndirectGestureFired = NO;
static NSInteger gPrevForceTouchStage = 0;

static void kuku_mac_lookup_window_flags(uintptr_t win_ptr, int *out_sys_keys, int *out_trackpad) {
    int sk = 0;
    int tp = 0;
    if (win_ptr != 0) {
        os_unfair_lock_lock(&gMacHookTableLock);
        for (int i = 0; i < KUKU_MAC_MAX_ARMED_WINDOWS; i++) {
            if (gMacArmedWindows[i].win_ptr == win_ptr) {
                sk = gMacArmedWindows[i].sys_keys;
                tp = gMacArmedWindows[i].trackpad;
                break;
            }
        }
        os_unfair_lock_unlock(&gMacHookTableLock);
    }
    if (out_sys_keys) *out_sys_keys = sk;
    if (out_trackpad) *out_trackpad = tp;
}

static void kuku_mac_recompute_armed_counts_locked(int *out_sys_count, int *out_tp_count) {
    int sk = 0;
    int tp = 0;
    for (int i = 0; i < KUKU_MAC_MAX_ARMED_WINDOWS; i++) {
        if (gMacArmedWindows[i].win_ptr != 0) {
            if (gMacArmedWindows[i].sys_keys) sk++;
            if (gMacArmedWindows[i].trackpad) tp++;
        }
    }
    atomic_store_explicit(&gMacSysKeyArmedCount, sk, memory_order_release);
    atomic_store_explicit(&gMacTrackpadArmedCount, tp, memory_order_release);
    if (out_sys_count) *out_sys_count = sk;
    if (out_tp_count) *out_tp_count = tp;
}

static int kuku_mac_flags_changed_is_down(uint16_t keycode, uint64_t flags) {
    switch (keycode) {
        case 0x3B: // Left Control
            return ((flags & 0x00000001ULL) != 0)
                ? 1
                : (((flags & kCGEventFlagMaskControl) != 0 && (flags & 0x00002000ULL) == 0) ? 1 : 0);
        case 0x3E: // Right Control
            return ((flags & 0x00002000ULL) != 0) ? 1 : 0;
        case 0x38: // Left Shift
            return ((flags & 0x00000002ULL) != 0)
                ? 1
                : (((flags & kCGEventFlagMaskShift) != 0 && (flags & 0x00000004ULL) == 0) ? 1 : 0);
        case 0x3C: // Right Shift
            return ((flags & 0x00000004ULL) != 0) ? 1 : 0;
        case 0x37: // Left Command
            return ((flags & 0x00000008ULL) != 0)
                ? 1
                : (((flags & kCGEventFlagMaskCommand) != 0 && (flags & 0x00000010ULL) == 0) ? 1 : 0);
        case 0x36: // Right Command
            return ((flags & 0x00000010ULL) != 0) ? 1 : 0;
        case 0x3A: // Left Option
            return ((flags & 0x00000020ULL) != 0)
                ? 1
                : (((flags & kCGEventFlagMaskAlternate) != 0 && (flags & 0x00000040ULL) == 0) ? 1 : 0);
        case 0x3D: // Right Option
            return ((flags & 0x00000040ULL) != 0) ? 1 : 0;
        case 0x39: // Caps Lock
            return ((flags & kCGEventFlagMaskAlphaShift) != 0) ? 1 : 0;
        case 0x3F: // Fn / Globe
            return ((flags & kCGEventFlagMaskSecondaryFn) != 0) ? 1 : 0;
        default:
            return 0;
    }
}

static uint8_t kuku_map_ns_phase_to_krp(NSEventPhase phase) {
    if ((phase & NSEventPhaseBegan) != 0) return 1;
    if ((phase & (NSEventPhaseChanged | NSEventPhaseStationary)) != 0) return 2;
    if ((phase & NSEventPhaseEnded) != 0) return 3;
    if ((phase & NSEventPhaseCancelled) != 0) return 4;
    if ((phase & NSEventPhaseMayBegin) != 0) return 5;
    return 0;
}

static uint8_t kuku_pack_ns_scroll_phases(NSEventPhase phase, NSEventPhase momentum) {
    uint8_t low = kuku_map_ns_phase_to_krp(phase);
    uint8_t high = 0;
    if ((momentum & NSEventPhaseBegan) != 0) {
        high = 1;
    } else if ((momentum & (NSEventPhaseChanged | NSEventPhaseStationary)) != 0) {
        high = 2;
    } else if ((momentum & (NSEventPhaseEnded | NSEventPhaseCancelled)) != 0) {
        high = 3;
    }
    return (uint8_t)((low & 0x0F) | ((high & 0x0F) << 4));
}

// Tracks the monotonic timestamp (ns) of the last synthetic precise scroll phase emitted when
// scroll smoothers like Mos / SmoothScroll emit `hasPreciseScrollingDeltas == YES` with
// `phase == 0 && momentumPhase == 0`.
static _Atomic(uint64_t) gMacLastSynthPreciseScrollNs = 0;
static const uint64_t KUKU_SYNTH_SCROLL_NEW_GESTURE_GAP_NS = 150ULL * 1000000ULL;

static void kuku_mac_event_client_xy(NSWindow *win, NSEvent *ev, double *out_x, double *out_y) {
    double cx = 0.0;
    double cy = 0.0;
    if (win) {
        NSPoint locInWin = ev ? [ev locationInWindow] : [win mouseLocationOutsideOfEventStream];
        NSView *cv = [win contentView];
        if (cv) {
            NSPoint pt = [cv convertPoint:locInWin fromView:nil];
            NSRect b = [cv bounds];
            cx = pt.x;
            cy = [cv isFlipped] ? pt.y : (b.size.height - pt.y);
        } else {
            NSRect f = [win frame];
            cx = locInWin.x;
            cy = f.size.height - locInWin.y;
        }
    }
    if (out_x) *out_x = cx;
    if (out_y) *out_y = cy;
}

static void kuku_mac_apply_indirect_touches_recursive(NSView *view, BOOL enabled) {
    if (!view) return;
    NSTouchTypeMask cur = [view allowedTouchTypes];
    if (enabled) {
        [view setAllowedTouchTypes:(cur | NSTouchTypeMaskIndirect)];
    } else {
        [view setAllowedTouchTypes:(cur & ~NSTouchTypeMaskIndirect)];
    }
    for (NSView *sub in [view subviews]) {
        kuku_mac_apply_indirect_touches_recursive(sub, enabled);
    }
}

static void kuku_mac_reset_indirect_touches(void) {
    gIndirectTouchCount = 0;
    gIndirectPeakFingers = 0;
    gIndirectGestureFired = NO;
}

static void kuku_mac_process_indirect_gesture_event(
    NSWindow *win,
    uintptr_t win_ptr,
    NSEvent *ev,
    int alt_held,
    double client_x,
    double client_y
) {
    KukuMacTrackpadHookCallback trackpadCb =
        atomic_load_explicit(&gMacTrackpadCb, memory_order_acquire);
    if (!win || !ev || !trackpadCb) return;
    if (ev.type == NSEventTypeEndGesture) {
        kuku_mac_reset_indirect_touches();
        return;
    }
    NSView *cv = [win contentView];
    NSSet<NSTouch *> *touching = [ev touchesMatchingPhase:NSTouchPhaseTouching inView:cv];
    NSUInteger activeCount = touching.count;
    if (activeCount < 3) {
        if (activeCount == 0) {
            kuku_mac_reset_indirect_touches();
        } else if (activeCount <= 2 && gIndirectGestureFired) {
            // Keep latch until fingers lift below 2 or EndGesture arrives.
            gIndirectTouchCount = 0;
        }
        return;
    }
    if (gIndirectGestureFired) {
        return;
    }

    // Reconcile active touch identities (3 or 4+ fingers)
    KukuIndirectTouchTrack updated[KUKU_MAX_INDIRECT_TOUCHES];
    int updatedCount = 0;
    for (NSTouch *t in touching) {
        if (updatedCount >= KUKU_MAX_INDIRECT_TOUCHES) break;
        uintptr_t idHash = (uintptr_t)[t.identity hash];
        NSPoint np = t.normalizedPosition;
        int foundIdx = -1;
        for (int i = 0; i < gIndirectTouchCount; i++) {
            if (gIndirectTouches[i].identity_hash == idHash) {
                foundIdx = i;
                break;
            }
        }
        if (foundIdx >= 0 && gIndirectPeakFingers == (int)activeCount) {
            updated[updatedCount] = gIndirectTouches[foundIdx];
            updated[updatedCount].cur_x = np.x;
            updated[updatedCount].cur_y = np.y;
        } else {
            // Re-baseline start coordinates whenever finger count transitions (e.g. 3 -> 4)
            updated[updatedCount].identity_hash = idHash;
            updated[updatedCount].start_x = np.x;
            updated[updatedCount].start_y = np.y;
            updated[updatedCount].cur_x = np.x;
            updated[updatedCount].cur_y = np.y;
        }
        updatedCount++;
    }

    memcpy(gIndirectTouches, updated, sizeof(KukuIndirectTouchTrack) * (size_t)updatedCount);
    gIndirectTouchCount = updatedCount;
    if (updatedCount > gIndirectPeakFingers) {
        gIndirectPeakFingers = updatedCount;
    }
    if (updatedCount < 3) {
        return;
    }

    double sx = 0.0, sy = 0.0, cx = 0.0, cy = 0.0;
    for (int i = 0; i < updatedCount; i++) {
        sx += gIndirectTouches[i].start_x;
        sy += gIndirectTouches[i].start_y;
        cx += gIndirectTouches[i].cur_x;
        cy += gIndirectTouches[i].cur_y;
    }
    sx /= (double)updatedCount;
    sy /= (double)updatedCount;
    cx /= (double)updatedCount;
    cy /= (double)updatedCount;

    double dx = cx - sx;
    double dy = cy - sy;

    if (updatedCount >= 4) {
        double rStart = 0.0;
        double rCur = 0.0;
        for (int i = 0; i < updatedCount; i++) {
            double dsx = gIndirectTouches[i].start_x - sx;
            double dsy = gIndirectTouches[i].start_y - sy;
            double dcx = gIndirectTouches[i].cur_x - cx;
            double dcy = gIndirectTouches[i].cur_y - cy;
            rStart += sqrt(dsx * dsx + dsy * dsy);
            rCur += sqrt(dcx * dcx + dcy * dcy);
        }
        rStart /= (double)updatedCount;
        rCur /= (double)updatedCount;
        double dr = rCur - rStart;
        double centroidMove = sqrt(dx * dx + dy * dy);
        if (fabs(dr) >= 0.075 && fabs(dr) > centroidMove * 1.15) {
            gIndirectGestureFired = YES;
            // 4-finger pinch in -> Launchpad (8); 4-finger spread out -> ShowDesktop (9)
            uint8_t kind = (dr < 0.0) ? 8 : 9;
            trackpadCb(win_ptr, kind, 0, (float)dr, 0.0f, alt_held, client_x, client_y);
            return;
        }
    }

    if (fabs(dx) >= 0.115 && fabs(dx) > fabs(dy) * 1.35) {
        gIndirectGestureFired = YES;
        // Natural Mac Spaces swipe: fingers swipe Left (`dx < 0`) -> Next Space (`+1.0`),
        // fingers swipe Right (`dx > 0`) -> Previous Space (`-1.0`).
        float spaceDir = (dx < 0.0) ? 1.0f : -1.0f;
        trackpadCb(win_ptr, 7 /* SwitchSpace */, 0, spaceDir, 0.0f, alt_held, client_x, client_y);
        return;
    }

    if (fabs(dy) >= 0.12 && fabs(dy) > fabs(dx) * 1.35) {
        gIndirectGestureFired = YES;
        // Trackpad normalized Y is 0 at bottom, 1 at top:
        // fingers swipe Up (`dy > 0`) -> MissionControl (5), Down (`dy < 0`) -> AppExpose (6).
        uint8_t kind = (dy > 0.0) ? 5 : 6;
        trackpadCb(win_ptr, kind, 0, (float)dy, 0.0f, alt_held, client_x, client_y);
    }
}

static CGEventRef kuku_mac_cgevent_tap_callback(
    CGEventTapProxy proxy,
    CGEventType type,
    CGEventRef event,
    void *refcon
) {
    (void)proxy;
    (void)refcon;

    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        pthread_mutex_lock(&gMacCgTapThreadMutex);
        if (gMacCgEventTap != NULL &&
            atomic_load_explicit(&gMacSysKeyArmedCount, memory_order_acquire) > 0) {
            CGEventTapEnable(gMacCgEventTap, true);
            atomic_store_explicit(&gMacCgTapActive, 1, memory_order_release);
        } else {
            atomic_store_explicit(&gMacCgTapActive, 0, memory_order_release);
        }
        pthread_mutex_unlock(&gMacCgTapThreadMutex);
        KukuMacKeyHookCallback cb = atomic_load_explicit(&gMacKeyCb, memory_order_acquire);
        if (cb != NULL) {
            uintptr_t lastWin = atomic_load_explicit(&gMacLastSysKeyWindowPtr, memory_order_acquire);
            cb(lastWin, 0xFFFF, 0, 0, 0, 2);
        }
        return event;
    }

    if (!event) {
        return event;
    }

    // Never re-capture synthetic events injected by our own host backend on the same Mac.
    if (CGEventGetIntegerValueField(event, kCGEventSourceUserData) == KUKU_SYNTHETIC_EVENT_MAGIC) {
        return event;
    }

    // System-defined media / brightness / volume keys (`NX_SYSDEFINED = 14`).
    // Read pure CoreGraphics integer fields ONLY — NEVER call `+[NSEvent eventWithCGEvent:]`
    // on this background tap thread (CapsLock `NX_SYSDEFINED` triggers HIToolbox TSM/TIS
    // `dispatch_assert_queue(main)` SIGTRAP crashes on macOS).
    if ((uint32_t)type == 14) {
        KukuMacMediaKeyHookCallback mediaCb =
            atomic_load_explicit(&gMacMediaCb, memory_order_acquire);
        if (atomic_load_explicit(&gMacAppIsActive, memory_order_acquire) == 0 ||
            atomic_load_explicit(&gMacSysKeyArmedCount, memory_order_acquire) <= 0 ||
            mediaCb == NULL) {
            return event;
        }
        uintptr_t keyWin = atomic_load_explicit(&gMacKeyWindowPtr, memory_order_acquire);
        int sysKeys = 0;
        kuku_mac_lookup_window_flags(keyWin, &sysKeys, NULL);
        if (!sysKeys) {
            return event;
        }
        int64_t subtype = CGEventGetIntegerValueField(event, (CGEventField)99);
        if (subtype == 0) {
            subtype = CGEventGetIntegerValueField(event, (CGEventField)83);
        }
        if (subtype == 8 /* NX_SUBTYPE_AUX_CONTROL_BUTTONS */) {
            uint64_t data1 = (uint64_t)CGEventGetIntegerValueField(event, (CGEventField)149);
            int nxKey = (int)((data1 & 0xFFFF0000ULL) >> 16);
            int keyState = (int)((data1 & 0x0000FF00ULL) >> 8);
            if (keyState == 0x0A || keyState == 0x0B) {
                switch (nxKey) {
                    case 0:  // SOUND_UP
                    case 1:  // SOUND_DOWN
                    case 2:  // BRIGHTNESS_UP
                    case 3:  // BRIGHTNESS_DOWN
                    case 7:  // MUTE
                    case 14: // EJECT
                    case 16: // PLAY
                    case 17: // NEXT
                    case 18: // PREVIOUS
                    case 19: // FAST
                    case 20: // REWIND
                        mediaCb(keyWin, nxKey, keyState == 0x0A ? 1 : 0);
                        return NULL;
                    default:
                        break;
                }
            }
        }
        return event;
    }

    if (type != kCGEventKeyDown && type != kCGEventKeyUp && type != kCGEventFlagsChanged) {
        return event;
    }

    KukuMacKeyHookCallback keyCb = atomic_load_explicit(&gMacKeyCb, memory_order_acquire);
    if (!keyCb) {
        return event;
    }

    uint16_t keycode = (uint16_t)CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
    uint64_t flags = (uint64_t)CGEventGetFlags(event);
    int isDown = 0;
    int isRepeat = 0;
    if (type == kCGEventKeyDown) {
        isDown = 1;
        isRepeat = CGEventGetIntegerValueField(event, kCGKeyboardEventAutorepeat) != 0 ? 1 : 0;
    } else if (type == kCGEventKeyUp) {
        isDown = 0;
    } else {
        isDown = kuku_mac_flags_changed_is_down(keycode, flags);
    }

    int appActive = atomic_load_explicit(&gMacAppIsActive, memory_order_acquire);
    uintptr_t keyWin = atomic_load_explicit(&gMacKeyWindowPtr, memory_order_acquire);
    int sysKeys = 0;
    if (appActive && keyWin != 0) {
        kuku_mac_lookup_window_flags(keyWin, &sysKeys, NULL);
    }

    uintptr_t targetWin = 0;
    if (sysKeys && keyWin != 0) {
        targetWin = keyWin;
        atomic_store_explicit(&gMacLastSysKeyWindowPtr, keyWin, memory_order_release);
    } else if (!isDown) {
        // Allow keyUp cleanup for keys swallowed immediately prior to focus change.
        targetWin = atomic_load_explicit(&gMacLastSysKeyWindowPtr, memory_order_acquire);
    }

    int swallowed = keyCb(
        sysKeys ? targetWin : (isDown ? 0 : targetWin),
        keycode,
        isDown,
        isRepeat,
        flags,
        1
    );
    // Keep Command modifier state intact in WindowServer for Cmd+Click while forwarding
    // MetaLeft/MetaRight in strict FIFO order via `keyCb`.
    if (type == kCGEventFlagsChanged && (keycode == 0x37 || keycode == 0x36)) {
        return event;
    }
    return swallowed ? NULL : event;
}

static void *kuku_mac_cgevent_tap_thread_main(void *arg) {
    (void)arg;
    @autoreleasepool {
        // Tap keyDown, keyUp, flagsChanged, and NX_SYSDEFINED (bit 14) at session level.
        CGEventMask mask = CGEventMaskBit(kCGEventKeyDown)
                         | CGEventMaskBit(kCGEventKeyUp)
                         | CGEventMaskBit(kCGEventFlagsChanged)
                         | (1ULL << 14);
        CFMachPortRef tap = CGEventTapCreate(
            kCGSessionEventTap,
            kCGHeadInsertEventTap,
            kCGEventTapOptionDefault,
            mask,
            kuku_mac_cgevent_tap_callback,
            NULL
        );
        if (!tap) {
            atomic_store_explicit(&gMacCgTapActive, 0, memory_order_release);
            pthread_mutex_lock(&gMacCgTapThreadMutex);
            gMacCgTapThreadStarted = 0;
            pthread_mutex_unlock(&gMacCgTapThreadMutex);
            return NULL;
        }

        CFRunLoopSourceRef src = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0);
        CFRunLoopRef rl = CFRunLoopGetCurrent();

        pthread_mutex_lock(&gMacCgTapThreadMutex);
        gMacCgEventTap = tap;
        gMacCgTapRunLoop = rl;
        int wantEnable = atomic_load_explicit(&gMacSysKeyArmedCount, memory_order_acquire) > 0;
        CGEventTapEnable(tap, wantEnable ? true : false);
        atomic_store_explicit(&gMacCgTapActive, wantEnable ? 1 : 0, memory_order_release);
        pthread_mutex_unlock(&gMacCgTapThreadMutex);

        if (src) {
            CFRunLoopAddSource(rl, src, kCFRunLoopCommonModes);
            CFRelease(src);
        }
        CFRunLoopRun();

        pthread_mutex_lock(&gMacCgTapThreadMutex);
        gMacCgTapRunLoop = NULL;
        gMacCgEventTap = NULL;
        gMacCgTapThreadStarted = 0;
        atomic_store_explicit(&gMacCgTapActive, 0, memory_order_release);
        pthread_mutex_unlock(&gMacCgTapThreadMutex);
        CFRelease(tap);
    }
    return NULL;
}

static void kuku_mac_sync_cgevent_tap_state(int sys_key_armed_count) {
    if (sys_key_armed_count > 0 && AXIsProcessTrusted()) {
        pthread_mutex_lock(&gMacCgTapThreadMutex);
        if (gMacCgEventTap != NULL) {
            CGEventTapEnable(gMacCgEventTap, true);
            atomic_store_explicit(&gMacCgTapActive, 1, memory_order_release);
            pthread_mutex_unlock(&gMacCgTapThreadMutex);
            return;
        }
        if (!gMacCgTapThreadStarted) {
            gMacCgTapThreadStarted = 1;
            pthread_t tid;
            pthread_attr_t attr;
            pthread_attr_init(&attr);
            pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
            if (pthread_create(&tid, &attr, kuku_mac_cgevent_tap_thread_main, NULL) != 0) {
                gMacCgTapThreadStarted = 0;
            }
            pthread_attr_destroy(&attr);
        }
        pthread_mutex_unlock(&gMacCgTapThreadMutex);
    } else {
        pthread_mutex_lock(&gMacCgTapThreadMutex);
        if (gMacCgEventTap != NULL) {
            CGEventTapEnable(gMacCgEventTap, false);
        }
        atomic_store_explicit(&gMacCgTapActive, 0, memory_order_release);
        pthread_mutex_unlock(&gMacCgTapThreadMutex);
    }
}

static void kuku_mac_ensure_appkit_monitors_on_main(void) {
    if (!gMacDidBecomeActiveObs) {
        NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
        atomic_store_explicit(&gMacAppIsActive, [NSApp isActive] ? 1 : 0, memory_order_release);
        NSWindow *kw = [NSApp keyWindow];
        atomic_store_explicit(&gMacKeyWindowPtr, (uintptr_t)(__bridge void *)kw, memory_order_release);

        gMacDidBecomeActiveObs = [nc addObserverForName:NSApplicationDidBecomeActiveNotification
                                                 object:nil
                                                  queue:[NSOperationQueue mainQueue]
                                             usingBlock:^(__unused NSNotification *note) {
            atomic_store_explicit(&gMacAppIsActive, 1, memory_order_release);
            NSWindow *curKw = [NSApp keyWindow];
            atomic_store_explicit(&gMacKeyWindowPtr, (uintptr_t)(__bridge void *)curKw, memory_order_release);
            int sk = atomic_load_explicit(&gMacSysKeyArmedCount, memory_order_acquire);
            if (sk > 0) {
                kuku_mac_sync_cgevent_tap_state(sk);
            }
        }];

        gMacDidResignActiveObs = [nc addObserverForName:NSApplicationDidResignActiveNotification
                                                 object:nil
                                                  queue:[NSOperationQueue mainQueue]
                                             usingBlock:^(__unused NSNotification *note) {
            atomic_store_explicit(&gMacAppIsActive, 0, memory_order_release);
            atomic_store_explicit(&gMacKeyWindowPtr, 0, memory_order_release);
            kuku_mac_reset_indirect_touches();
            KukuMacKeyHookCallback cb = atomic_load_explicit(&gMacKeyCb, memory_order_acquire);
            if (cb != NULL) {
                uintptr_t lastWin = atomic_exchange_explicit(&gMacLastSysKeyWindowPtr, 0, memory_order_acq_rel);
                cb(lastWin, 0xFFFF, 0, 0, 0, 2);
            }
        }];

        gMacWinDidBecomeKeyObs = [nc addObserverForName:NSWindowDidBecomeKeyNotification
                                                 object:nil
                                                  queue:[NSOperationQueue mainQueue]
                                             usingBlock:^(NSNotification *note) {
            atomic_store_explicit(&gMacAppIsActive, [NSApp isActive] ? 1 : 0, memory_order_release);
            atomic_store_explicit(&gMacKeyWindowPtr, (uintptr_t)(__bridge void *)note.object, memory_order_release);
        }];

        gMacWinDidResignKeyObs = [nc addObserverForName:NSWindowDidResignKeyNotification
                                                 object:nil
                                                  queue:[NSOperationQueue mainQueue]
                                             usingBlock:^(NSNotification *note) {
            uintptr_t resigned = (uintptr_t)(__bridge void *)note.object;
            uintptr_t expected = resigned;
            atomic_compare_exchange_strong(&gMacKeyWindowPtr, &expected, (uintptr_t)(__bridge void *)[NSApp keyWindow]);
            kuku_mac_reset_indirect_touches();
            int sk = 0;
            kuku_mac_lookup_window_flags(resigned, &sk, NULL);
            if (sk) {
                KukuMacKeyHookCallback cb = atomic_load_explicit(&gMacKeyCb, memory_order_acquire);
                if (cb != NULL) {
                    cb(resigned, 0xFFFF, 0, 0, 0, 2);
                }
            }
        }];
    }

    if (gMacLocalEventMonitor) {
        return;
    }

    NSEventMask mask = NSEventMaskMagnify
                     | NSEventMaskRotate
                     | NSEventMaskSwipe
                     | NSEventMaskSmartMagnify
                     | NSEventMaskPressure
                     | NSEventMaskScrollWheel
                     | NSEventMaskGesture
                     | NSEventMaskBeginGesture
                     | NSEventMaskEndGesture
                     | NSEventMaskKeyDown
                     | NSEventMaskKeyUp
                     | NSEventMaskFlagsChanged
                     | NSEventMaskSystemDefined;

    gMacLocalEventMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:mask
                                                                  handler:^NSEvent * _Nullable(NSEvent *ev) {
        if (!ev) return ev;

        int totalSys = atomic_load_explicit(&gMacSysKeyArmedCount, memory_order_acquire);
        int totalTp = atomic_load_explicit(&gMacTrackpadArmedCount, memory_order_acquire);
        if (totalSys <= 0 && totalTp <= 0) {
            return ev;
        }

        CGEventRef cgRef = [ev CGEvent];
        if (cgRef && CGEventGetIntegerValueField(cgRef, kCGEventSourceUserData) == KUKU_SYNTHETIC_EVENT_MAGIC) {
            return ev;
        }

        NSWindow *win = [ev window];
        if (!win) {
            win = [NSApp keyWindow];
        }
        uintptr_t winPtr = (uintptr_t)(__bridge void *)win;
        int sysKeys = 0;
        int trackpad = 0;
        kuku_mac_lookup_window_flags(winPtr, &sysKeys, &trackpad);

        NSEventType evType = [ev type];
        NSEventModifierFlags modFlags = [ev modifierFlags];
        int altHeld = ((modFlags & NSEventModifierFlagOption) != 0) ? 1 : 0;

        // 1. Trackpad gestures & phased continuous scrolling
        KukuMacTrackpadHookCallback trackpadCb =
            atomic_load_explicit(&gMacTrackpadCb, memory_order_acquire);
        if (trackpad && trackpadCb != NULL && win != nil && [win isKeyWindow]) {
            double clientX = 0.0;
            double clientY = 0.0;
            switch (evType) {
                case NSEventTypeScrollWheel: {
                    if ([ev hasPreciseScrollingDeltas]) {
                        uint8_t packed = kuku_pack_ns_scroll_phases([ev phase], [ev momentumPhase]);
                        CGFloat sdx = [ev scrollingDeltaX];
                        CGFloat sdy = [ev scrollingDeltaY];
                        if (packed == 0) {
                            // Smoothers like Mos / SmoothScroll or Magic Mouse drivers may emit
                            // precise pixel scroll deltas without native NSEvent phases.
                            // Synthesize `Began` (1) after >150ms idle gap or `Changed` (2) while
                            // streaming so the host takes the continuous pixel path (1.0x) instead
                            // of falling back to the unphased 0.32x discrete wheel path.
                            if (fabs(sdx) > 1e-4 || fabs(sdy) > 1e-4) {
                                uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                                uint64_t prevNs = atomic_exchange_explicit(
                                    &gMacLastSynthPreciseScrollNs,
                                    nowNs,
                                    memory_order_acq_rel
                                );
                                bool isNewGesture = (prevNs == 0)
                                    || (nowNs < prevNs)
                                    || ((nowNs - prevNs) > KUKU_SYNTH_SCROLL_NEW_GESTURE_GAP_NS);
                                packed = isNewGesture ? 1 : 2;
                            }
                        } else {
                            atomic_store_explicit(
                                &gMacLastSynthPreciseScrollNs,
                                0,
                                memory_order_release
                            );
                        }
                        if (packed != 0) {
                            kuku_mac_event_client_xy(win, ev, &clientX, &clientY);
                            trackpadCb(
                                winPtr,
                                0, // ScrollPhase
                                packed,
                                (float)sdx,
                                (float)sdy,
                                altHeld,
                                clientX,
                                clientY
                            );
                        }
                    }
                    return ev;
                }
                case NSEventTypeMagnify: {
                    kuku_mac_event_client_xy(win, ev, &clientX, &clientY);
                    uint8_t ph = kuku_map_ns_phase_to_krp([ev phase]);
                    trackpadCb(winPtr, 1, ph, (float)[ev magnification], 0.0f, altHeld, clientX, clientY);
                    return nil;
                }
                case NSEventTypeRotate: {
                    kuku_mac_event_client_xy(win, ev, &clientX, &clientY);
                    uint8_t ph = kuku_map_ns_phase_to_krp([ev phase]);
                    trackpadCb(winPtr, 2, ph, (float)[ev rotation], 0.0f, altHeld, clientX, clientY);
                    return nil;
                }
                case NSEventTypeSmartMagnify: {
                    kuku_mac_event_client_xy(win, ev, &clientX, &clientY);
                    trackpadCb(winPtr, 3, 0, 0.0f, 0.0f, altHeld, clientX, clientY);
                    return nil;
                }
                case NSEventTypeSwipe: {
                    kuku_mac_event_client_xy(win, ev, &clientX, &clientY);
                    CGFloat dx = [ev deltaX];
                    CGFloat dy = [ev deltaY];
                    if (fabs(dx) >= fabs(dy) && dx != 0.0) {
                        float navVal = (dx > 0.0) ? -1.0f : 1.0f;
                        trackpadCb(winPtr, 4, 0, navVal, (float)(-dy), altHeld, clientX, clientY);
                    } else if (dy != 0.0) {
                        trackpadCb(winPtr, (dy > 0.0) ? 5 : 6, 0, (float)dy, 0.0f, altHeld, clientX, clientY);
                    }
                    return nil;
                }
                case NSEventTypePressure: {
                    NSInteger stage = [ev stage];
                    if (stage >= 2 && gPrevForceTouchStage < 2) {
                        kuku_mac_event_client_xy(win, ev, &clientX, &clientY);
                        trackpadCb(winPtr, 10, 0, [ev pressure], 0.0f, altHeld, clientX, clientY);
                    }
                    gPrevForceTouchStage = stage;
                    return ev;
                }
                case NSEventTypeBeginGesture:
                case NSEventTypeGesture:
                case NSEventTypeEndGesture: {
                    kuku_mac_event_client_xy(win, ev, &clientX, &clientY);
                    kuku_mac_process_indirect_gesture_event(win, winPtr, ev, altHeld, clientX, clientY);
                    return ev;
                }
                default:
                    break;
            }
        }

        // 2. When `CGEventTap` is active, suppress duplicate WKWebView DOM `FlagsChanged` for Command
        //    so `MetaLeft`/`MetaRight` only flow through the tap's strict FIFO stream.
        if (atomic_load_explicit(&gMacCgTapActive, memory_order_acquire) != 0) {
            if (sysKeys && win != nil && [win isKeyWindow] && evType == NSEventTypeFlagsChanged) {
                uint16_t kc = [ev keyCode];
                if (kc == 0x37 || kc == 0x36) {
                    return nil;
                }
            }
        } else {
            KukuMacMediaKeyHookCallback mediaCb =
                atomic_load_explicit(&gMacMediaCb, memory_order_acquire);
            if (evType == NSEventTypeSystemDefined && [ev subtype] == 8 && sysKeys && mediaCb != NULL) {
                int nxKey = (int)(([ev data1] & 0xFFFF0000) >> 16);
                int keyState = (int)(([ev data1] & 0x0000FF00) >> 8);
                if (keyState == 0x0A || keyState == 0x0B) {
                    switch (nxKey) {
                        case 0:
                        case 1:
                        case 2:
                        case 3:
                        case 7:
                        case 14:
                        case 16:
                        case 17:
                        case 18:
                        case 19:
                        case 20:
                            mediaCb(winPtr, nxKey, keyState == 0x0A ? 1 : 0);
                            return nil;
                        default:
                            break;
                    }
                }
            }

            KukuMacKeyHookCallback keyCb =
                atomic_load_explicit(&gMacKeyCb, memory_order_acquire);
            if ((evType == NSEventTypeKeyDown || evType == NSEventTypeKeyUp || evType == NSEventTypeFlagsChanged) &&
                keyCb != NULL) {
                uint16_t keycode = [ev keyCode];
                uint64_t flags = cgRef ? (uint64_t)CGEventGetFlags(cgRef) : (uint64_t)modFlags;
                int isDown = 0;
                int isRepeat = 0;
                if (evType == NSEventTypeKeyDown) {
                    isDown = 1;
                    isRepeat = [ev isARepeat] ? 1 : 0;
                } else if (evType == NSEventTypeKeyUp) {
                    isDown = 0;
                } else {
                    isDown = kuku_mac_flags_changed_is_down(keycode, flags);
                }
                uintptr_t targetWin = 0;
                if (sysKeys && win != nil && [win isKeyWindow]) {
                    targetWin = winPtr;
                    atomic_store_explicit(&gMacLastSysKeyWindowPtr, winPtr, memory_order_release);
                } else if (!isDown) {
                    targetWin = atomic_load_explicit(&gMacLastSysKeyWindowPtr, memory_order_acquire);
                }
                int swallowed = keyCb(
                    (sysKeys && win != nil && [win isKeyWindow]) ? targetWin : (isDown ? 0 : targetWin),
                    keycode,
                    isDown,
                    isRepeat,
                    flags,
                    0
                );
                if (swallowed) {
                    return nil;
                }
            }
        }

        return ev;
    }];
}

void kuku_macos_register_controller_input_callbacks(
    KukuMacKeyHookCallback key_cb,
    KukuMacMediaKeyHookCallback media_cb,
    KukuMacTrackpadHookCallback trackpad_cb
) {
    atomic_store_explicit(&gMacKeyCb, key_cb, memory_order_release);
    atomic_store_explicit(&gMacMediaCb, media_cb, memory_order_release);
    atomic_store_explicit(&gMacTrackpadCb, trackpad_cb, memory_order_release);
}

void kuku_macos_set_window_input_capture(
    uintptr_t ns_window_ptr,
    int system_keys_enabled,
    int trackpad_enabled
) {
    if (ns_window_ptr == 0) return;

    int sysCount = 0;
    int tpCount = 0;
    os_unfair_lock_lock(&gMacHookTableLock);
    int foundIdx = -1;
    int freeIdx = -1;
    for (int i = 0; i < KUKU_MAC_MAX_ARMED_WINDOWS; i++) {
        if (gMacArmedWindows[i].win_ptr == ns_window_ptr) {
            foundIdx = i;
            break;
        }
        if (freeIdx < 0 && gMacArmedWindows[i].win_ptr == 0) {
            freeIdx = i;
        }
    }
    int slotIdx = (foundIdx >= 0) ? foundIdx : freeIdx;
    if (slotIdx >= 0) {
        if (!system_keys_enabled && !trackpad_enabled) {
            gMacArmedWindows[slotIdx].win_ptr = 0;
            gMacArmedWindows[slotIdx].sys_keys = 0;
            gMacArmedWindows[slotIdx].trackpad = 0;
        } else {
            gMacArmedWindows[slotIdx].win_ptr = ns_window_ptr;
            gMacArmedWindows[slotIdx].sys_keys = system_keys_enabled ? 1 : 0;
            gMacArmedWindows[slotIdx].trackpad = trackpad_enabled ? 1 : 0;
        }
    }
    kuku_mac_recompute_armed_counts_locked(&sysCount, &tpCount);
    os_unfair_lock_unlock(&gMacHookTableLock);

    kuku_mac_sync_cgevent_tap_state(sysCount);

    dispatch_block_t uiBlock = ^{
        @autoreleasepool {
            @try {
                if (sysCount > 0 || tpCount > 0) {
                    kuku_mac_ensure_appkit_monitors_on_main();
                }
                atomic_store_explicit(&gMacAppIsActive, [NSApp isActive] ? 1 : 0, memory_order_release);
                NSWindow *curKw = [NSApp keyWindow];
                atomic_store_explicit(&gMacKeyWindowPtr, (uintptr_t)(__bridge void *)curKw, memory_order_release);
                // Verify window pointer still exists in `[NSApp windows]` before dereferencing!
                for (NSWindow *candidate in [NSApp windows]) {
                    if ((uintptr_t)(__bridge void *)candidate == ns_window_ptr) {
                        kuku_mac_apply_indirect_touches_recursive(
                            [candidate contentView],
                            trackpad_enabled != 0 ? YES : NO
                        );
                        if ([candidate isKeyWindow]) {
                            atomic_store_explicit(&gMacKeyWindowPtr, ns_window_ptr, memory_order_release);
                        }
                        break;
                    }
                }
                int liveSys = atomic_load_explicit(&gMacSysKeyArmedCount, memory_order_acquire);
                kuku_mac_sync_cgevent_tap_state(liveSys);
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
    };

    if ([NSThread isMainThread]) {
        uiBlock();
    } else {
        dispatch_async(dispatch_get_main_queue(), uiBlock);
    }
}

void kuku_macos_refresh_window_focus(uintptr_t ns_window_ptr) {
    dispatch_block_t uiBlock = ^{
        @autoreleasepool {
            int sysCount = atomic_load_explicit(&gMacSysKeyArmedCount, memory_order_acquire);
            int tpCount = atomic_load_explicit(&gMacTrackpadArmedCount, memory_order_acquire);
            if (sysCount > 0 || tpCount > 0) {
                kuku_mac_ensure_appkit_monitors_on_main();
            }
            atomic_store_explicit(&gMacAppIsActive, [NSApp isActive] ? 1 : 0, memory_order_release);
            NSWindow *curKw = [NSApp keyWindow];
            uintptr_t resolvedKw = (uintptr_t)(__bridge void *)curKw;
            if (resolvedKw == 0 && ns_window_ptr != 0) {
                for (NSWindow *candidate in [NSApp windows]) {
                    if ((uintptr_t)(__bridge void *)candidate == ns_window_ptr && [candidate isKeyWindow]) {
                        resolvedKw = ns_window_ptr;
                        break;
                    }
                }
            }
            atomic_store_explicit(&gMacKeyWindowPtr, resolvedKw, memory_order_release);
            if (sysCount > 0) {
                kuku_mac_sync_cgevent_tap_state(sysCount);
            }
        }
    };

    if ([NSThread isMainThread]) {
        uiBlock();
    } else {
        dispatch_async(dispatch_get_main_queue(), uiBlock);
    }
}

void kuku_macos_clear_window_input_capture(uintptr_t ns_window_ptr) {
    if (ns_window_ptr == 0) return;
    int sysCount = 0;
    os_unfair_lock_lock(&gMacHookTableLock);
    for (int i = 0; i < KUKU_MAC_MAX_ARMED_WINDOWS; i++) {
        if (gMacArmedWindows[i].win_ptr == ns_window_ptr) {
            gMacArmedWindows[i].win_ptr = 0;
            gMacArmedWindows[i].sys_keys = 0;
            gMacArmedWindows[i].trackpad = 0;
        }
    }
    kuku_mac_recompute_armed_counts_locked(&sysCount, NULL);
    os_unfair_lock_unlock(&gMacHookTableLock);

    uintptr_t expectedKey = ns_window_ptr;
    atomic_compare_exchange_strong(&gMacKeyWindowPtr, &expectedKey, 0);
    uintptr_t expectedLast = ns_window_ptr;
    atomic_compare_exchange_strong(&gMacLastSysKeyWindowPtr, &expectedLast, 0);

    kuku_mac_sync_cgevent_tap_state(sysCount);
}

// ---------------------------------------------------------------------------
// Global Boss Key via Carbon RegisterEventHotKey (works without Accessibility)
// ---------------------------------------------------------------------------

typedef void (*KukuMacBossKeyCallback)(void);
static _Atomic(KukuMacBossKeyCallback) gMacBossKeyCb = NULL;
static EventHotKeyRef gMacBossHotKeyRef = NULL;
static _Atomic(KukuMacBossKeyCallback) gMacDisconnectKeyCb = NULL;
static EventHotKeyRef gMacDisconnectHotKeyRef = NULL;
static EventHandlerRef gMacBossEventHandlerRef = NULL;

static OSStatus kuku_mac_boss_hotkey_handler(
    EventHandlerCallRef nextHandler,
    EventRef theEvent,
    void *userData
) {
    (void)nextHandler;
    (void)userData;
    EventHotKeyID hkId;
    if (GetEventParameter(
            theEvent,
            kEventParamDirectObject,
            typeEventHotKeyID,
            NULL,
            sizeof(hkId),
            NULL,
            &hkId
        ) == noErr) {
        if (hkId.signature == 'KUKU') {
            if (hkId.id == 1) {
                KukuMacBossKeyCallback cb =
                    atomic_load_explicit(&gMacBossKeyCb, memory_order_acquire);
                if (cb != NULL) {
                    cb();
                }
            } else if (hkId.id == 2) {
                KukuMacBossKeyCallback cb =
                    atomic_load_explicit(&gMacDisconnectKeyCb, memory_order_acquire);
                if (cb != NULL) {
                    cb();
                }
            }
        }
    }
    return noErr;
}

static void kuku_mac_ensure_hotkey_handler_main(void) {
    if (gMacBossEventHandlerRef == NULL) {
        EventTypeSpec spec;
        spec.eventClass = kEventClassKeyboard;
        spec.eventKind = kEventHotKeyPressed;
        InstallApplicationEventHandler(
            &kuku_mac_boss_hotkey_handler,
            1,
            &spec,
            NULL,
            &gMacBossEventHandlerRef
        );
    }
}

void kuku_macos_set_boss_key_callback(KukuMacBossKeyCallback cb) {
    atomic_store_explicit(&gMacBossKeyCb, cb, memory_order_release);
}

int32_t kuku_macos_register_boss_hotkey(uint32_t keycode, uint32_t carbon_mods) {
    __block OSStatus result = noErr;
    dispatch_block_t work = ^{
        @autoreleasepool {
            if (gMacBossHotKeyRef != NULL) {
                UnregisterEventHotKey(gMacBossHotKeyRef);
                gMacBossHotKeyRef = NULL;
            }
            kuku_mac_ensure_hotkey_handler_main();
            EventHotKeyID hkId;
            hkId.signature = 'KUKU';
            hkId.id = 1;
            result = RegisterEventHotKey(
                keycode,
                carbon_mods,
                hkId,
                GetApplicationEventTarget(),
                0,
                &gMacBossHotKeyRef
            );
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
    return (int32_t)result;
}

void kuku_macos_unregister_boss_hotkey(void) {
    dispatch_block_t work = ^{
        @autoreleasepool {
            if (gMacBossHotKeyRef != NULL) {
                UnregisterEventHotKey(gMacBossHotKeyRef);
                gMacBossHotKeyRef = NULL;
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
}

int kuku_macos_register_disconnect_hotkey(uint32_t keycode, uint32_t mods, void (*cb)(void)) {
    __block OSStatus result = noErr;
    dispatch_block_t work = ^{
        @autoreleasepool {
            if (gMacDisconnectHotKeyRef != NULL) {
                UnregisterEventHotKey(gMacDisconnectHotKeyRef);
                gMacDisconnectHotKeyRef = NULL;
            }
            atomic_store_explicit(&gMacDisconnectKeyCb, cb, memory_order_release);
            if (cb == NULL) {
                return;
            }
            kuku_mac_ensure_hotkey_handler_main();
            EventHotKeyID hkId;
            hkId.signature = 'KUKU';
            hkId.id = 2;
            result = RegisterEventHotKey(
                keycode,
                mods,
                hkId,
                GetApplicationEventTarget(),
                0,
                &gMacDisconnectHotKeyRef
            );
            if (result != noErr) {
                gMacDisconnectHotKeyRef = NULL;
                atomic_store_explicit(&gMacDisconnectKeyCb, NULL, memory_order_release);
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
    return (int)result;
}

void kuku_macos_unregister_disconnect_hotkey(void) {
    dispatch_block_t work = ^{
        @autoreleasepool {
            if (gMacDisconnectHotKeyRef != NULL) {
                UnregisterEventHotKey(gMacDisconnectHotKeyRef);
                gMacDisconnectHotKeyRef = NULL;
            }
            atomic_store_explicit(&gMacDisconnectKeyCb, NULL, memory_order_release);
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
}

// ---------------------------------------------------------------------------
// Borderless Fullscreen with True Local Menu Bar & Dock Suppression
// ---------------------------------------------------------------------------

#define KUKU_MAC_MAX_BORDERLESS_FS_WINDOWS 32

@interface KukuMacBorderlessFsState : NSObject
@property (nonatomic, assign) NSRect frame;
@property (nonatomic, assign) NSWindowStyleMask styleMask;
@property (nonatomic, assign) BOOL movable;
@property (nonatomic, assign) BOOL hasShadow;
@property (nonatomic, assign) NSWindowLevel level;
@property (nonatomic, assign) NSWindowCollectionBehavior collectionBehavior;
@property (nonatomic, assign) BOOL titlebarAppearsTransparent;
@property (nonatomic, assign) NSWindowTitleVisibility titleVisibility;
@end

@implementation KukuMacBorderlessFsState
@end

static os_unfair_lock gMacBorderlessFsPtrLock = OS_UNFAIR_LOCK_INIT;
static uintptr_t gMacBorderlessFsPtrs[KUKU_MAC_MAX_BORDERLESS_FS_WINDOWS];
static NSMutableDictionary<NSNumber *, KukuMacBorderlessFsState *> *gMacBorderlessFsStates = nil;
static BOOL gMacBorderlessFsHasBaseOpts = NO;
static NSApplicationPresentationOptions gMacBorderlessFsBaseOpts = NSApplicationPresentationDefault;
static BOOL gMacBorderlessFsObsInstalled = NO;

static void kuku_mac_borderless_fs_ptr_set(uintptr_t ptr, int present) {
    if (ptr == 0) return;
    os_unfair_lock_lock(&gMacBorderlessFsPtrLock);
    int foundIdx = -1;
    int freeIdx = -1;
    for (int i = 0; i < KUKU_MAC_MAX_BORDERLESS_FS_WINDOWS; i++) {
        if (gMacBorderlessFsPtrs[i] == ptr) {
            foundIdx = i;
            break;
        }
        if (freeIdx < 0 && gMacBorderlessFsPtrs[i] == 0) {
            freeIdx = i;
        }
    }
    if (present) {
        if (foundIdx < 0 && freeIdx >= 0) {
            gMacBorderlessFsPtrs[freeIdx] = ptr;
        }
    } else if (foundIdx >= 0) {
        gMacBorderlessFsPtrs[foundIdx] = 0;
    }
    os_unfair_lock_unlock(&gMacBorderlessFsPtrLock);
}

static NSWindow *kuku_mac_find_live_window_on_main(uintptr_t ns_window_ptr) {
    if (ns_window_ptr == 0) return nil;
    for (NSWindow *candidate in [NSApp windows]) {
        if ((uintptr_t)(__bridge void *)candidate == ns_window_ptr) {
            return candidate;
        }
    }
    return nil;
}

static void kuku_mac_apply_presentation_options_on_main(NSApplicationPresentationOptions opts) {
    @try {
        [NSApp setPresentationOptions:opts];
    } @catch (NSException *ex) {
        (void)ex;
    }
}

static void kuku_mac_sync_borderless_fs_presentation_on_main(void) {
    if (!NSApp) return;
    NSWindow *kw = [NSApp keyWindow];
    if (kw != nil && (([kw styleMask] & NSWindowStyleMaskFullScreen) != 0)) {
        // Never overwrite AppKit presentation options while any window is in a native Space.
        return;
    }

    uintptr_t kwPtr = (uintptr_t)(__bridge void *)kw;
    BOOL shouldHideLocalChrome = NO;
    if ([NSApp isActive] &&
        ![NSApp isHidden] &&
        kw != nil &&
        [kw isVisible] &&
        ![kw isMiniaturized] &&
        gMacBorderlessFsStates != nil) {
        NSNumber *key = @((unsigned long long)kwPtr);
        if (gMacBorderlessFsStates[key] != nil) {
            shouldHideLocalChrome = YES;
        }
    }

    if (shouldHideLocalChrome) {
        if (!gMacBorderlessFsHasBaseOpts) {
            NSApplicationPresentationOptions cur = [NSApp presentationOptions];
            cur &= ~(NSApplicationPresentationFullScreen
                     | NSApplicationPresentationHideMenuBar
                     | NSApplicationPresentationAutoHideMenuBar
                     | NSApplicationPresentationHideDock
                     | NSApplicationPresentationAutoHideDock
                     | NSApplicationPresentationAutoHideToolbar);
            gMacBorderlessFsBaseOpts = cur;
            gMacBorderlessFsHasBaseOpts = YES;
        }
        kuku_mac_apply_presentation_options_on_main(
            NSApplicationPresentationHideMenuBar | NSApplicationPresentationHideDock
        );
    } else if (gMacBorderlessFsHasBaseOpts) {
        kuku_mac_apply_presentation_options_on_main(gMacBorderlessFsBaseOpts);
        if (gMacBorderlessFsStates == nil || [gMacBorderlessFsStates count] == 0) {
            gMacBorderlessFsHasBaseOpts = NO;
            gMacBorderlessFsBaseOpts = NSApplicationPresentationDefault;
        }
    }
}

static void kuku_mac_ensure_borderless_fs_observers_on_main(void) {
    if (gMacBorderlessFsObsInstalled) return;
    gMacBorderlessFsObsInstalled = YES;
    NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
    NSOperationQueue *mq = [NSOperationQueue mainQueue];

    void (^resync)(NSNotification *) = ^(__unused NSNotification *note) {
        kuku_mac_sync_borderless_fs_presentation_on_main();
        NSWindow *kw = [NSApp keyWindow];
        if (kw && gMacBorderlessFsStates &&
            gMacBorderlessFsStates[@((unsigned long long)(uintptr_t)(__bridge void *)kw)] != nil) {
            [kw setAcceptsMouseMovedEvents:YES];
        }
    };
    [nc addObserverForName:NSWindowDidBecomeKeyNotification object:nil queue:mq usingBlock:resync];
    [nc addObserverForName:NSWindowDidResignKeyNotification object:nil queue:mq usingBlock:resync];
    [nc addObserverForName:NSApplicationDidBecomeActiveNotification object:nil queue:mq usingBlock:resync];
    [nc addObserverForName:NSApplicationDidResignActiveNotification object:nil queue:mq usingBlock:resync];
    [nc addObserverForName:NSApplicationDidHideNotification object:nil queue:mq usingBlock:resync];

    [nc addObserverForName:NSApplicationDidChangeScreenParametersNotification
                    object:nil
                     queue:mq
                usingBlock:^(__unused NSNotification *note) {
        if (!gMacBorderlessFsStates || [gMacBorderlessFsStates count] == 0) return;
        for (NSNumber *key in [gMacBorderlessFsStates allKeys]) {
            uintptr_t ptr = (uintptr_t)[key unsignedLongLongValue];
            NSWindow *w = kuku_mac_find_live_window_on_main(ptr);
            if (!w) {
                kuku_mac_borderless_fs_ptr_set(ptr, 0);
                [gMacBorderlessFsStates removeObjectForKey:key];
                continue;
            }
            NSScreen *scr = [w screen] ?: [NSScreen mainScreen];
            if (scr) {
                [w setFrame:[scr frame] display:YES];
            }
        }
        kuku_mac_sync_borderless_fs_presentation_on_main();
    }];

    [nc addObserverForName:NSWindowWillCloseNotification
                    object:nil
                     queue:mq
                usingBlock:^(NSNotification *note) {
        uintptr_t ptr = (uintptr_t)(__bridge void *)note.object;
        if (ptr == 0) return;
        kuku_mac_borderless_fs_ptr_set(ptr, 0);
        if (gMacBorderlessFsStates) {
            [gMacBorderlessFsStates removeObjectForKey:@((unsigned long long)ptr)];
        }
        kuku_mac_sync_borderless_fs_presentation_on_main();
    }];
}

static void kuku_mac_refresh_tracking_areas_recursive(NSView *view) {
    if (!view) return;
    [view updateTrackingAreas];
    for (NSView *sub in [view subviews]) {
        kuku_mac_refresh_tracking_areas_recursive(sub);
    }
}

static void kuku_mac_restore_window_mouse_tracking_on_main(
    NSWindow *win,
    NSResponder *savedFirstResponder
) {
    if (!win) return;
    [win setIgnoresMouseEvents:NO];
    [win setAcceptsMouseMovedEvents:YES];
    [win makeKeyAndOrderFront:nil];
    if (savedFirstResponder &&
        [savedFirstResponder isKindOfClass:[NSView class]] &&
        [(NSView *)savedFirstResponder window] == win) {
        [win makeFirstResponder:savedFirstResponder];
    } else {
        NSResponder *cur = [win firstResponder];
        NSView *cv = [win contentView];
        if ((cur == nil || cur == win) && cv != nil) {
            [win makeFirstResponder:cv];
        }
    }
    NSView *cv = [win contentView];
    if (cv) {
        [cv setNeedsLayout:YES];
        [cv layoutSubtreeIfNeeded];
        kuku_mac_refresh_tracking_areas_recursive(cv);
        [win invalidateCursorRectsForView:cv];
    }
    [win resetCursorRects];
}

int kuku_macos_set_borderless_fullscreen(uintptr_t ns_window_ptr, int enabled) {
    if (ns_window_ptr == 0) return 0;
    __block int result = 0;
    dispatch_block_t work = ^{
        @autoreleasepool {
            @try {
                if (!gMacBorderlessFsStates) {
                    gMacBorderlessFsStates = [[NSMutableDictionary alloc] init];
                }
                NSNumber *key = @((unsigned long long)ns_window_ptr);
                NSWindow *win = kuku_mac_find_live_window_on_main(ns_window_ptr);

                if (enabled) {
                    if (!win) {
                        kuku_mac_borderless_fs_ptr_set(ns_window_ptr, 0);
                        [gMacBorderlessFsStates removeObjectForKey:key];
                        result = 0;
                        return;
                    }
                    if (([win styleMask] & NSWindowStyleMaskFullScreen) != 0) {
                        [win setAcceptsMouseMovedEvents:YES];
                        result = 1;
                        return;
                    }
                    NSScreen *scr = [win screen] ?: [NSScreen mainScreen];
                    if (gMacBorderlessFsStates[key] != nil) {
                        if (scr) {
                            [win setFrame:[scr frame] display:YES];
                        }
                        [win setAcceptsMouseMovedEvents:YES];
                        kuku_mac_sync_borderless_fs_presentation_on_main();
                        result = 1;
                        return;
                    }

                    KukuMacBorderlessFsState *st = [[KukuMacBorderlessFsState alloc] init];
                    st.frame = [win frame];
                    st.styleMask = [win styleMask];
                    st.movable = [win isMovable];
                    st.hasShadow = [win hasShadow];
                    st.level = [win level];
                    st.collectionBehavior = [win collectionBehavior];
                    st.titlebarAppearsTransparent = [win titlebarAppearsTransparent];
                    st.titleVisibility = [win titleVisibility];

                    kuku_mac_ensure_borderless_fs_observers_on_main();
                    gMacBorderlessFsStates[key] = st;
                    kuku_mac_borderless_fs_ptr_set(ns_window_ptr, 1);

                    NSResponder *fr = [win firstResponder];
                    [win setStyleMask:NSWindowStyleMaskBorderless];
                    [win setAcceptsMouseMovedEvents:YES];
                    [win setHasShadow:NO];
                    [win setMovable:NO];
                    if (scr) {
                        [win setFrame:[scr frame] display:YES];
                    }
                    kuku_mac_restore_window_mouse_tracking_on_main(win, fr);
                    dispatch_after(
                        dispatch_time(DISPATCH_TIME_NOW, (int64_t)(60 * NSEC_PER_MSEC)),
                        dispatch_get_main_queue(),
                        ^{
                            @autoreleasepool {
                                NSWindow *live = kuku_mac_find_live_window_on_main(ns_window_ptr);
                                if (!live) return;
                                [live setAcceptsMouseMovedEvents:YES];
                                NSView *lcv = [live contentView];
                                if (lcv) {
                                    kuku_mac_refresh_tracking_areas_recursive(lcv);
                                    [live invalidateCursorRectsForView:lcv];
                                }
                                [live resetCursorRects];
                            }
                        }
                    );
                    atomic_store_explicit(&gMacAppIsActive, [NSApp isActive] ? 1 : 0, memory_order_release);
                    atomic_store_explicit(&gMacKeyWindowPtr, ns_window_ptr, memory_order_release);
                    kuku_mac_sync_borderless_fs_presentation_on_main();
                    result = 1;
                } else {
                    KukuMacBorderlessFsState *st = gMacBorderlessFsStates[key];
                    [gMacBorderlessFsStates removeObjectForKey:key];
                    kuku_mac_borderless_fs_ptr_set(ns_window_ptr, 0);
                    kuku_mac_sync_borderless_fs_presentation_on_main();

                    if (st && win && (([win styleMask] & NSWindowStyleMaskFullScreen) == 0)) {
                        NSResponder *fr = [win firstResponder];
                        [win setStyleMask:st.styleMask];
                        [win setAcceptsMouseMovedEvents:YES];
                        [win setTitlebarAppearsTransparent:st.titlebarAppearsTransparent];
                        [win setTitleVisibility:st.titleVisibility];
                        [win setHasShadow:st.hasShadow];
                        [win setMovable:st.movable];
                        [win setLevel:st.level];
                        [win setCollectionBehavior:st.collectionBehavior];
                        [win setFrame:st.frame display:YES];
                        kuku_mac_restore_window_mouse_tracking_on_main(win, fr);
                        dispatch_after(
                            dispatch_time(DISPATCH_TIME_NOW, (int64_t)(60 * NSEC_PER_MSEC)),
                            dispatch_get_main_queue(),
                            ^{
                                @autoreleasepool {
                                    NSWindow *live = kuku_mac_find_live_window_on_main(ns_window_ptr);
                                    if (!live) return;
                                    [live setAcceptsMouseMovedEvents:YES];
                                    NSView *lcv = [live contentView];
                                    if (lcv) {
                                        kuku_mac_refresh_tracking_areas_recursive(lcv);
                                        [live invalidateCursorRectsForView:lcv];
                                    }
                                    [live resetCursorRects];
                                }
                            }
                        );
                        atomic_store_explicit(&gMacKeyWindowPtr, ns_window_ptr, memory_order_release);
                    } else if (win) {
                        [win setAcceptsMouseMovedEvents:YES];
                    }
                    result = 0;
                }
            } @catch (NSException *ex) {
                (void)ex;
                result = 0;
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
    return result;
}

int kuku_macos_is_borderless_fullscreen(uintptr_t ns_window_ptr) {
    if (ns_window_ptr == 0) return 0;
    int found = 0;
    os_unfair_lock_lock(&gMacBorderlessFsPtrLock);
    for (int i = 0; i < KUKU_MAC_MAX_BORDERLESS_FS_WINDOWS; i++) {
        if (gMacBorderlessFsPtrs[i] == ns_window_ptr) {
            found = 1;
            break;
        }
    }
    os_unfair_lock_unlock(&gMacBorderlessFsPtrLock);
    return found;
}

void kuku_macos_clear_borderless_fullscreen(uintptr_t ns_window_ptr) {
    if (ns_window_ptr != 0) {
        kuku_mac_borderless_fs_ptr_set(ns_window_ptr, 0);
    }
    dispatch_block_t work = ^{
        @autoreleasepool {
            if (ns_window_ptr != 0 && gMacBorderlessFsStates) {
                [gMacBorderlessFsStates removeObjectForKey:@((unsigned long long)ns_window_ptr)];
            }
            kuku_mac_sync_borderless_fs_presentation_on_main();
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_async(dispatch_get_main_queue(), work);
    }
}

int kuku_macos_get_window_notch_geometry(
    uintptr_t ns_window_ptr,
    double *out_top_inset_px,
    double *out_notch_left_px,
    double *out_notch_right_px
) {
    if (out_top_inset_px) *out_top_inset_px = 0.0;
    if (out_notch_left_px) *out_notch_left_px = 0.0;
    if (out_notch_right_px) *out_notch_right_px = 0.0;
    if (ns_window_ptr == 0) return 0;

    __block double topInsetOut = 0.0;
    __block double notchLeftOut = 0.0;
    __block double notchRightOut = 0.0;
    __block int ok = 0;

    dispatch_block_t work = ^{
        @autoreleasepool {
            @try {
                if (@available(macOS 12.0, *)) {
                    NSWindow *win = kuku_mac_find_live_window_on_main(ns_window_ptr);
                    if (!win) {
                        ok = 0;
                        return;
                    }
                    NSScreen *scr = [win screen] ?: [NSScreen mainScreen];
                    if (!scr) {
                        ok = 1;
                        return;
                    }
                    CGFloat topInset = scr.safeAreaInsets.top;
                    if (topInset <= 0.5) {
                        ok = 1;
                        return;
                    }
                    NSRect winFrame = [win frame];
                    NSRect scrFrame = [scr frame];
                    CGFloat overlapTop = topInset - (NSMaxY(scrFrame) - NSMaxY(winFrame));
                    if (overlapTop <= 0.5) {
                        ok = 1;
                        return;
                    }
                    NSRect auxL = scr.auxiliaryTopLeftArea;
                    NSRect auxR = scr.auxiliaryTopRightArea;
                    CGFloat notchMinX = (auxL.size.width > 0.5)
                        ? NSMaxX(auxL)
                        : (NSMinX(scrFrame) + scrFrame.size.width * 0.42);
                    CGFloat notchMaxX = (auxR.size.width > 0.5)
                        ? NSMinX(auxR)
                        : (NSMinX(scrFrame) + scrFrame.size.width * 0.58);
                    CGFloat localLeft = fmax(0.0, notchMinX - NSMinX(winFrame));
                    CGFloat localRight = fmin(winFrame.size.width, notchMaxX - NSMinX(winFrame));
                    if (localRight > localLeft + 1.0) {
                        topInsetOut = (double)overlapTop;
                        notchLeftOut = (double)localLeft;
                        notchRightOut = (double)localRight;
                    }
                }
                ok = 1;
            } @catch (NSException *ex) {
                (void)ex;
                ok = 0;
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }

    if (out_top_inset_px) *out_top_inset_px = topInsetOut;
    if (out_notch_left_px) *out_notch_left_px = notchLeftOut;
    if (out_notch_right_px) *out_notch_right_px = notchRightOut;
    return ok;
}

void kuku_macos_sync_fullscreen_presentation(void) {
    dispatch_block_t work = ^{
        @autoreleasepool {
            kuku_mac_sync_borderless_fs_presentation_on_main();
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_async(dispatch_get_main_queue(), work);
    }
}

void kuku_macos_activate_app(void) {
    dispatch_block_t work = ^{
        @autoreleasepool {
            [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_async(dispatch_get_main_queue(), work);
    }
}

void kuku_macos_clear_local_event_suppression(void) {
    CGEventSourceRef src = CGEventSourceCreate(kCGEventSourceStateCombinedSessionState);
    if (src) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        CGEventSourceSetLocalEventsSuppressionInterval(src, 0.0);
#pragma clang diagnostic pop
        CFRelease(src);
    }
}

typedef void (*kuku_rel_mouse_cb)(double dx, double dy, uint8_t hw_buttons, uint8_t is_button_edge);

static id s_kuku_rel_mouse_monitor = nil;
static _Atomic(kuku_rel_mouse_cb) s_kuku_rel_mouse_cb = NULL;
static _Atomic(int) s_kuku_rel_mouse_installed = 0;

int kuku_macos_start_relative_mouse_monitor(kuku_rel_mouse_cb cb) {
    if (cb == NULL) {
        return 0;
    }
    __block int installed = 0;
    dispatch_block_t work = ^{
        @autoreleasepool {
            @try {
                if (s_kuku_rel_mouse_monitor != nil) {
                    [NSEvent removeMonitor:s_kuku_rel_mouse_monitor];
                    s_kuku_rel_mouse_monitor = nil;
                }
                atomic_store_explicit(&s_kuku_rel_mouse_installed, 0, memory_order_release);
                atomic_store_explicit(&s_kuku_rel_mouse_cb, cb, memory_order_release);
                NSEventMask mask = NSEventMaskMouseMoved
                                 | NSEventMaskLeftMouseDragged
                                 | NSEventMaskRightMouseDragged
                                 | NSEventMaskOtherMouseDragged
                                 | NSEventMaskLeftMouseDown
                                 | NSEventMaskLeftMouseUp
                                 | NSEventMaskRightMouseDown
                                 | NSEventMaskRightMouseUp
                                 | NSEventMaskOtherMouseDown
                                 | NSEventMaskOtherMouseUp;
                id monitor = [NSEvent addLocalMonitorForEventsMatchingMask:mask
                                                                   handler:^NSEvent * _Nullable(NSEvent *ev) {
                    if (ev != nil) {
                        uint8_t hw_buttons = (uint8_t)([NSEvent pressedMouseButtons] & 0x1Fu);
                        uint8_t is_edge = 0;
                        NSEventType et = [ev type];
                        if (et == NSEventTypeLeftMouseDown) {
                            hw_buttons |= 0x01u;
                            is_edge = 1;
                        } else if (et == NSEventTypeLeftMouseDragged) {
                            hw_buttons |= 0x01u;
                        } else if (et == NSEventTypeLeftMouseUp) {
                            hw_buttons &= (uint8_t)~0x01u;
                            is_edge = 1;
                        } else if (et == NSEventTypeRightMouseDown) {
                            hw_buttons |= 0x02u;
                            is_edge = 1;
                        } else if (et == NSEventTypeRightMouseDragged) {
                            hw_buttons |= 0x02u;
                        } else if (et == NSEventTypeRightMouseUp) {
                            hw_buttons &= (uint8_t)~0x02u;
                            is_edge = 1;
                        } else if (et == NSEventTypeOtherMouseDown || et == NSEventTypeOtherMouseDragged || et == NSEventTypeOtherMouseUp) {
                            NSInteger btnNum = [ev buttonNumber];
                            if (btnNum >= 2 && btnNum <= 4) {
                                uint8_t bit = (uint8_t)(1u << btnNum);
                                if (et == NSEventTypeOtherMouseUp) {
                                    hw_buttons &= (uint8_t)~bit;
                                } else {
                                    hw_buttons |= bit;
                                }
                            }
                            if (et != NSEventTypeOtherMouseDragged) {
                                is_edge = 1;
                            }
                        }
                        double dx = [ev deltaX];
                        double dy = [ev deltaY];
                        kuku_rel_mouse_cb activeCb = atomic_load_explicit(&s_kuku_rel_mouse_cb, memory_order_acquire);
                        if (activeCb != NULL && (is_edge != 0 || dx != 0.0 || dy != 0.0)) {
                            activeCb(dx, dy, hw_buttons, is_edge);
                        }
                    }
                    return ev;
                }];
                if (monitor != nil) {
                    s_kuku_rel_mouse_monitor = monitor;
                    atomic_store_explicit(&s_kuku_rel_mouse_installed, 1, memory_order_release);
                    installed = 1;
                } else {
                    atomic_store_explicit(&s_kuku_rel_mouse_cb, NULL, memory_order_release);
                    installed = 0;
                }
            } @catch (NSException *ex) {
                (void)ex;
                atomic_store_explicit(&s_kuku_rel_mouse_cb, NULL, memory_order_release);
                atomic_store_explicit(&s_kuku_rel_mouse_installed, 0, memory_order_release);
                installed = 0;
            }
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
    return installed;
}

void kuku_macos_stop_relative_mouse_monitor(void) {
    atomic_store_explicit(&s_kuku_rel_mouse_cb, NULL, memory_order_release);
    if (atomic_load_explicit(&s_kuku_rel_mouse_installed, memory_order_acquire) == 0) {
        return;
    }
    dispatch_block_t work = ^{
        @autoreleasepool {
            @try {
                if (s_kuku_rel_mouse_monitor != nil) {
                    [NSEvent removeMonitor:s_kuku_rel_mouse_monitor];
                    s_kuku_rel_mouse_monitor = nil;
                }
            } @catch (NSException *ex) {
                (void)ex;
            }
            atomic_store_explicit(&s_kuku_rel_mouse_installed, 0, memory_order_release);
        }
    };
    if ([NSThread isMainThread]) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
}
