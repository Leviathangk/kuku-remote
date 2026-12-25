import CKukuIosRing
import Darwin
import Foundation
#if canImport(Accelerate)
import Accelerate
#endif
#if canImport(CoreMedia)
import CoreMedia
#endif
#if canImport(CoreVideo)
import CoreVideo
#endif
#if canImport(ImageIO)
import ImageIO
#endif
#if canImport(ReplayKit)
import ReplayKit
#endif
#if canImport(VideoToolbox)
import VideoToolbox
#endif

#if canImport(ReplayKit) && canImport(VideoToolbox) && canImport(CoreMedia) && canImport(CoreVideo)

/// Commercial-grade iOS ReplayKit Broadcast Upload Extension engine (`docs/08` §2.2 & §4.3).
///
/// Designed specifically to stay well below iOS ReplayKit's strict `50 MB` Jetsam process limit:
/// - Fixed `4.43 MiB` `MAP_SHARED` App Group ring (`group.com.kukuvm.remote`) with lock-free seqlocks.
/// - Zero retained ReplayKit `CMSampleBuffer` / `IOSurface` references across callbacks (prevents
///   ReplayKit producer starvation).
/// - Single compact NV12 shadow surface (`<= 900x1600`, ~`2.1 MB`) retained solely for `< 25 ms`
///   on-demand forced IDR re-encoding when a controller reconnects while the iPhone/iPad screen is
///   completely static.
/// - `500 ms` monotonic heartbeat timer (`kuku_rp_touch_heartbeat`) paired with `ios_bridge.m`'s
///   `> 3,000 ms` stale-heartbeat cutoff so Jetsam kills or Control Center terminations never leave
///   the host UI stuck in "Sharing".
@objc(KukuReplayKitBroadcastHandler)
open class KukuReplayKitBroadcastHandler: RPBroadcastSampleHandler {
    private static let maxEncodedLongEdge: Int32 = 1600
    private static let maxEncodedShortEdge: Int32 = 900
    private static let defaultBitrateBps: Int32 = 6_000_000
    private static let previewMinIntervalMs: UInt64 = 33

    private let engineQueue = DispatchQueue(
        label: "com.kukuvm.remote.replaykit.encoder",
        qos: .userInteractive
    )

    private var mappedPtr: UnsafeMutableRawPointer?
    private var mappedLen: Int = 0

    // Zero-entitlement localhost loopback fallback (`127.0.0.1:17589`) used automatically when
    // Free Apple ID sideloading strips App Group entitlements (`mappedPtr == nil`).
    private var loopbackFd: Int32 = -1
    private var lastLoopbackConnectAttemptMs: UInt64 = 0
    private var loopbackTargetBitrateBps: Int32 = 6_000_000
    private var loopbackPreferHevc: Bool = false
    private var lastServedLoopbackIdrSeq: UInt32 = 0
    private var previewPackScratch: UnsafeMutablePointer<UInt8>?
    private var previewPackScratchCap: Int = 0

    private var heartbeatTimer: DispatchSourceTimer?
    private var vtSession: VTCompressionSession?
    private var vtWidth: Int32 = 0
    private var vtHeight: Int32 = 0
    private var vtIsHevc: Bool = false
    private var vtBitrateBps: Int32 = 0

    private var annexBScratch: UnsafeMutablePointer<UInt8>?
    private var annexBScratchCap: Int = 0
    private var scratchLock = os_unfair_lock_s()

    private var shadowPixelBuffer: CVPixelBuffer?
    private var shadowRotationDeg: UInt32 = 0
    private var lastSampleOrientation: UInt32 = 1
    private var lastVtPtsUs: Int64 = 0
    private var lastFrameEncodeMs: UInt64 = 0
    private var lastPreviewWriteMs: UInt64 = 0
    private var forceNextKeyframe: Bool = true
    private var currentFrameRotationDeg: UInt32 = 0
    private var darwinObserverRegistered: Bool = false

    public override init() {
        super.init()
    }

    deinit {
        teardownSynchronously()
    }

    open override func broadcastStarted(withSetupInfo setupInfo: [String: NSObject]?) {
        _ = setupInfo
        engineQueue.sync {
            autoreleasepool {
                self.setupSharedMemoryLocked()
                self.allocateScratchIfNeededLocked()
                self.forceNextKeyframe = true
                let now = kuku_rp_monotonic_ms()
                if let reg = self.mappedPtr {
                    kuku_rp_set_state_raw(reg, KUKU_RP_STATE_ACTIVE, now)
                } else {
                    self.ensureLoopbackConnectedLocked(nowMs: now, forceAttempt: true)
                    self.sendLoopbackHeartbeatLocked(state: KUKU_RP_STATE_ACTIVE)
                }
                self.registerDarwinNotificationsLocked()
                self.startHeartbeatTimerLocked()
                Self.postDarwinStateNotification()
            }
        }
    }

    open override func broadcastPaused() {
        engineQueue.async { [weak self] in
            guard let self else { return }
            if let reg = self.mappedPtr {
                kuku_rp_set_state_raw(reg, KUKU_RP_STATE_PAUSED, kuku_rp_monotonic_ms())
            } else {
                self.sendLoopbackHeartbeatLocked(state: KUKU_RP_STATE_PAUSED)
            }
            Self.postDarwinStateNotification()
        }
    }

    open override func broadcastResumed() {
        engineQueue.async { [weak self] in
            guard let self else { return }
            self.forceNextKeyframe = true
            let now = kuku_rp_monotonic_ms()
            if let reg = self.mappedPtr {
                kuku_rp_set_state_raw(reg, KUKU_RP_STATE_ACTIVE, now)
            } else {
                self.ensureLoopbackConnectedLocked(nowMs: now, forceAttempt: true)
                self.sendLoopbackHeartbeatLocked(state: KUKU_RP_STATE_ACTIVE)
            }
            Self.postDarwinStateNotification()
        }
    }

    open override func broadcastFinished() {
        teardownSynchronously()
    }

    open override func processSampleBuffer(
        _ sampleBuffer: CMSampleBuffer,
        with sampleBufferType: RPSampleBufferType
    ) {
        if sampleBufferType != .video {
            return
        }
        guard CMSampleBufferDataIsReady(sampleBuffer),
              let srcPixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer)
        else {
            return
        }

        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let sampleOrientation = Self.extractSampleOrientation(from: sampleBuffer)

        // Copy/scale/rotate into our compact upright NV12 shadow surface inside an `autoreleasepool`
        // and return immediately so ReplayKit's scarce system IOSurface is released right away.
        engineQueue.sync {
            autoreleasepool {
                let nowMs = kuku_rp_monotonic_ms()
                if let reg = self.mappedPtr {
                    if kuku_rp_consume_stop_request_raw(reg) != 0 {
                        self.finishGracefullyFromHostRequestLocked()
                        return
                    }
                    var reqSeq: UInt32 = 0
                    if kuku_rp_consume_idr_request_raw(reg, &reqSeq) != 0 {
                        self.forceNextKeyframe = true
                    }
                    kuku_rp_touch_heartbeat_raw(reg, nowMs)
                } else {
                    self.ensureLoopbackConnectedLocked(nowMs: nowMs, forceAttempt: false)
                    if self.pollLoopbackControlHintsLocked() {
                        return
                    }
                }

                if sampleOrientation != self.lastSampleOrientation {
                    self.lastSampleOrientation = sampleOrientation
                    self.forceNextKeyframe = true
                }

                guard let compactBuf = self.copyAndScaleToShadowNV12Locked(
                    src: srcPixelBuffer,
                    orientation: sampleOrientation,
                    nowMs: nowMs
                ) else {
                    return
                }
                self.shadowRotationDeg = 0
                self.lastFrameEncodeMs = nowMs
                self.encodePixelBufferLocked(
                    compactBuf,
                    pts: pts,
                    nowMs: nowMs,
                    rotationDeg: 0,
                    forceKeyframe: self.forceNextKeyframe
                )
                self.forceNextKeyframe = false
            }
        }
    }

    // MARK: - Shared App Group Ring Setup & Teardown

    private static func extractProvisionedAppGroups(from bundleUrl: URL) -> [String] {
        let provUrl = bundleUrl.appendingPathComponent("embedded.mobileprovision", isDirectory: false)
        guard let raw = try? Data(contentsOf: provUrl), raw.count >= 64,
              let startTag = "<plist".data(using: .utf8),
              let endTag = "</plist>".data(using: .utf8),
              let startRange = raw.range(of: startTag),
              let endRange = raw.range(of: endTag, in: startRange.lowerBound..<raw.endIndex)
        else {
            return []
        }
        let xmlData = raw.subdata(in: startRange.lowerBound..<endRange.upperBound)
        guard let plist = try? PropertyListSerialization.propertyList(
            from: xmlData,
            options: [],
            format: nil
        ) as? [String: Any],
              let ent = plist["Entitlements"] as? [String: Any],
              let groups = ent["com.apple.security.application-groups"] as? [String]
        else {
            return []
        }
        return groups.filter { !$0.isEmpty }
    }

    private static func resolveAppGroupContainerUrl() -> URL? {
        var candidates: [String] = []
        let extBundleUrl = Bundle.main.bundleURL
        let parentAppUrl = extBundleUrl.deletingLastPathComponent().deletingLastPathComponent()
        for gid in extractProvisionedAppGroups(from: extBundleUrl) + extractProvisionedAppGroups(from: parentAppUrl) {
            if !candidates.contains(gid) {
                candidates.append(gid)
            }
        }
        if let alt = Bundle.main.object(forInfoDictionaryKey: "ALTAppGroups") as? [String] {
            for gid in alt where !gid.isEmpty && !candidates.contains(gid) {
                candidates.append(gid)
            }
        }
        if let custom = Bundle.main.object(forInfoDictionaryKey: "KukuAppGroupIdentifier") as? String,
           !custom.isEmpty, !candidates.contains(custom) {
            candidates.append(custom)
        }
        if !candidates.contains(KUKU_RP_APP_GROUP_ID) {
            candidates.append(KUKU_RP_APP_GROUP_ID)
        }
        for groupId in candidates {
            if let url = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: groupId) {
                return url
            }
        }
        return nil
    }

    private func setupSharedMemoryLocked() {
        if mappedPtr != nil {
            return
        }
        guard let groupUrl = Self.resolveAppGroupContainerUrl() else {
            return
        }
        let cachesDir = groupUrl.appendingPathComponent("Library/Caches", isDirectory: true)
        try? FileManager.default.createDirectory(at: cachesDir, withIntermediateDirectories: true)
        let fileUrl = groupUrl.appendingPathComponent(KUKU_RP_RING_REL_PATH, isDirectory: false)

        let fd = open(fileUrl.path, O_RDWR | O_CREAT, mode_t(0o600))
        if fd < 0 {
            return
        }
        let regionBytes = Int(kuku_rp_region_size())
        if ftruncate(fd, off_t(regionBytes)) != 0 {
            close(fd)
            return
        }
        let raw = mmap(nil, regionBytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0)
        close(fd)
        guard let validRaw = raw, validRaw != MAP_FAILED else {
            return
        }
        kuku_rp_region_init_raw(validRaw)
        mappedPtr = validRaw
        mappedLen = regionBytes
    }

    private func allocateScratchIfNeededLocked() {
        if annexBScratch != nil {
            return
        }
        let cap = Int(KUKU_RP_SLOT_PAYLOAD_CAP)
        annexBScratch = UnsafeMutablePointer<UInt8>.allocate(capacity: cap)
        annexBScratchCap = cap
    }

    private func teardownSynchronously() {
        let cleanup = {
            autoreleasepool {
                self.heartbeatTimer?.cancel()
                self.heartbeatTimer = nil
                self.unregisterDarwinNotificationsLocked()
                self.invalidateVtSessionLocked()
                self.shadowPixelBuffer = nil

                if let raw = self.mappedPtr {
                    kuku_rp_set_state_raw(raw, KUKU_RP_STATE_STOPPED, kuku_rp_monotonic_ms())
                    Self.postDarwinStateNotification()
                    if self.mappedLen > 0 {
                        munmap(raw, self.mappedLen)
                    }
                } else if self.loopbackFd >= 0 {
                    self.sendLoopbackHeartbeatLocked(state: KUKU_RP_STATE_STOPPED)
                    Self.postDarwinStateNotification()
                }
                self.closeLoopbackLocked()
                self.mappedPtr = nil
                self.mappedLen = 0
                if let pbuf = self.previewPackScratch {
                    pbuf.deallocate()
                    self.previewPackScratch = nil
                    self.previewPackScratchCap = 0
                }

                os_unfair_lock_lock(&self.scratchLock)
                if let ptr = self.annexBScratch {
                    ptr.deallocate()
                    self.annexBScratch = nil
                    self.annexBScratchCap = 0
                }
                os_unfair_lock_unlock(&self.scratchLock)
            }
        }
        if DispatchQueue.getSpecific(key: Self.queueKey) != nil {
            cleanup()
        } else {
            engineQueue.sync(execute: cleanup)
        }
    }

    private static let queueKey: DispatchSpecificKey<UInt8> = {
        let key = DispatchSpecificKey<UInt8>()
        return key
    }()

    // MARK: - Zero-Entitlement Localhost Loopback Bridge (`127.0.0.1:17589`)

    private func closeLoopbackLocked() {
        if loopbackFd >= 0 {
            close(loopbackFd)
            loopbackFd = -1
        }
    }

    private func ensureLoopbackConnectedLocked(nowMs: UInt64, forceAttempt: Bool) {
        if mappedPtr != nil || loopbackFd >= 0 {
            return
        }
        if !forceAttempt && lastLoopbackConnectAttemptMs != 0 && nowMs < lastLoopbackConnectAttemptMs + 500 {
            return
        }
        lastLoopbackConnectAttemptMs = nowMs

        let fd = socket(AF_INET, SOCK_STREAM, 0)
        if fd < 0 {
            return
        }
        var one: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        _ = setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, socklen_t(MemoryLayout<Int32>.size))

        let origFlags = fcntl(fd, F_GETFL, 0)
        if origFlags >= 0 {
            _ = fcntl(fd, F_SETFL, origFlags | O_NONBLOCK)
        }

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = UInt16(KUKU_RP_LOOPBACK_PORT).bigEndian
        addr.sin_addr.s_addr = UInt32(INADDR_LOOPBACK).bigEndian

        let rc = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { saPtr in
                connect(fd, saPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        if rc != 0 {
            if errno != EINPROGRESS {
                close(fd)
                return
            }
            var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
            if poll(&pfd, 1, 50) <= 0 || (pfd.revents & Int16(POLLOUT)) == 0 {
                close(fd)
                return
            }
            var sockErr: Int32 = 0
            var errLen = socklen_t(MemoryLayout<Int32>.size)
            if getsockopt(fd, SOL_SOCKET, SO_ERROR, &sockErr, &errLen) != 0 || sockErr != 0 {
                close(fd)
                return
            }
        }

        if origFlags >= 0 {
            _ = fcntl(fd, F_SETFL, origFlags & ~O_NONBLOCK)
        }
        var sndTimeout = timeval(tv_sec: 0, tv_usec: 150_000)
        _ = setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &sndTimeout, socklen_t(MemoryLayout<timeval>.size))

        loopbackFd = fd
        forceNextKeyframe = true
        _ = pollLoopbackControlHintsLocked()
    }

    private func writeLoopbackPacketLocked(
        pktType: UInt32,
        arg0: UInt32,
        arg1: UInt32,
        arg2: UInt32,
        arg3: UInt32,
        arg4: UInt32,
        payload: UnsafePointer<UInt8>?,
        payloadLen: Int
    ) -> Bool {
        if loopbackFd < 0 {
            return false
        }
        var hdr = KukuRpLoopbackPktHeader(
            magic: KUKU_RP_LOOPBACK_MAGIC,
            pkt_type: pktType,
            payload_len: UInt32(payloadLen),
            arg0: arg0,
            arg1: arg1,
            arg2: arg2,
            arg3: arg3,
            arg4: arg4
        )
        let hdrOk = withUnsafeBytes(of: &hdr) { raw -> Bool in
            guard let base = raw.baseAddress else { return false }
            var sent = 0
            while sent < raw.count {
                let n = send(loopbackFd, base.advanced(by: sent), raw.count - sent, 0)
                if n < 0 {
                    if errno == EINTR { continue }
                    return false
                }
                if n == 0 { return false }
                sent += n
            }
            return true
        }
        if !hdrOk {
            closeLoopbackLocked()
            return false
        }
        if payloadLen > 0, let ptr = payload {
            var sent = 0
            while sent < payloadLen {
                let n = send(loopbackFd, ptr.advanced(by: sent), payloadLen - sent, 0)
                if n < 0 {
                    if errno == EINTR { continue }
                    closeLoopbackLocked()
                    return false
                }
                if n == 0 {
                    closeLoopbackLocked()
                    return false
                }
                sent += n
            }
        }
        return true
    }

    private func sendLoopbackHeartbeatLocked(state: UInt32) {
        _ = writeLoopbackPacketLocked(
            pktType: KUKU_RP_PKT_HEARTBEAT,
            arg0: state,
            arg1: 0,
            arg2: 0,
            arg3: 0,
            arg4: 0,
            payload: nil,
            payloadLen: 0
        )
    }

    /// Non-blockingly drains any `KUKU_RP_PKT_CONTROL_HINTS` pushed by `ios_bridge.m`.
    /// Returns `true` if the host requested broadcast termination.
    private func pollLoopbackControlHintsLocked() -> Bool {
        if loopbackFd < 0 {
            return false
        }
        let hdrSize = MemoryLayout<KukuRpLoopbackPktHeader>.size
        while loopbackFd >= 0 {
            var hdr = KukuRpLoopbackPktHeader()
            let peeked = withUnsafeMutableBytes(of: &hdr) { raw -> Int in
                guard let base = raw.baseAddress else { return -1 }
                return recv(loopbackFd, base, hdrSize, MSG_PEEK | MSG_DONTWAIT)
            }
            if peeked < 0 {
                if errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR {
                    break
                }
                closeLoopbackLocked()
                break
            }
            if peeked == 0 {
                closeLoopbackLocked()
                break
            }
            if peeked < hdrSize {
                break
            }
            let got = withUnsafeMutableBytes(of: &hdr) { raw -> Int in
                guard let base = raw.baseAddress else { return -1 }
                return recv(loopbackFd, base, hdrSize, 0)
            }
            if got != hdrSize || hdr.magic != KUKU_RP_LOOPBACK_MAGIC {
                closeLoopbackLocked()
                break
            }
            if hdr.pkt_type == KUKU_RP_PKT_CONTROL_HINTS {
                if hdr.arg0 != 0 {
                    finishGracefullyFromHostRequestLocked()
                    return true
                }
                if hdr.arg1 != 0 && hdr.arg1 != lastServedLoopbackIdrSeq {
                    lastServedLoopbackIdrSeq = hdr.arg1
                    forceNextKeyframe = true
                }
                let hintBps = Int32(clamping: hdr.arg2)
                if hintBps >= 400_000 && hintBps <= 30_000_000 {
                    loopbackTargetBitrateBps = hintBps
                }
                loopbackPreferHevc = (hdr.arg4 != 0)
            }
        }
        return false
    }

    private func publishPreviewNv12OverLoopbackLocked(
        dstY: UnsafePointer<UInt8>,
        dstYStride: Int,
        dstUV: UnsafePointer<UInt8>,
        dstUVStride: Int,
        dstW: Int,
        dstH: Int,
        fullRange: UInt32
    ) {
        if loopbackFd < 0 || dstW < 2 || dstH < 2 {
            return
        }
        // Downscale preview dimensions if needed to fit within `KUKU_RP_PREVIEW_NV12_CAP`
        var pw = dstW & ~1
        var ph = dstH & ~1
        if pw > Int(KUKU_RP_PREVIEW_MAX_W) || ph > Int(KUKU_RP_PREVIEW_MAX_H) {
            let sx = Double(KUKU_RP_PREVIEW_MAX_W) / Double(pw)
            let sy = Double(KUKU_RP_PREVIEW_MAX_H) / Double(ph)
            let scale = min(sx, sy)
            pw = max(2, Int((Double(pw) * scale).rounded()) & ~1)
            ph = max(2, Int((Double(ph) * scale).rounded()) & ~1)
        }
        let yBytes = pw * ph
        let uvBytes = pw * (ph / 2)
        let total = yBytes + uvBytes
        if total <= 0 || total > Int(KUKU_RP_PREVIEW_NV12_CAP) {
            return
        }
        if previewPackScratch == nil || previewPackScratchCap < total {
            previewPackScratch?.deallocate()
            previewPackScratch = UnsafeMutablePointer<UInt8>.allocate(capacity: total)
            previewPackScratchCap = total
        }
        guard let pack = previewPackScratch else { return }
        if pw == dstW && ph == dstH {
            for y in 0..<ph {
                memcpy(pack.advanced(by: y * pw), dstY.advanced(by: y * dstYStride), pw)
            }
            let uvBase = pack.advanced(by: yBytes)
            for y in 0..<(ph / 2) {
                memcpy(uvBase.advanced(by: y * pw), dstUV.advanced(by: y * dstUVStride), pw)
            }
        } else {
            for y in 0..<ph {
                let sy = min(dstH - 1, (y * dstH) / ph)
                let sRow = dstY.advanced(by: sy * dstYStride)
                let dRow = pack.advanced(by: y * pw)
                for x in 0..<pw {
                    let sx = min(dstW - 1, (x * dstW) / pw)
                    dRow[x] = sRow[sx]
                }
            }
            let uvBase = pack.advanced(by: yBytes)
            let maxUvRow = max(0, (dstH / 2) - 1)
            let maxUvCol = max(0, (dstW & ~1) - 2)
            for yUv in 0..<(ph / 2) {
                let syUv = min(maxUvRow, (yUv * (dstH / 2)) / max(1, ph / 2))
                let sUvRow = dstUV.advanced(by: syUv * dstUVStride)
                let dUvRow = uvBase.advanced(by: yUv * pw)
                var x = 0
                while x < pw {
                    let sx = min(maxUvCol, ((x * dstW) / pw) & ~1)
                    dUvRow[x] = sUvRow[sx]
                    dUvRow[x + 1] = sUvRow[sx + 1]
                    x += 2
                }
            }
        }
        _ = writeLoopbackPacketLocked(
            pktType: KUKU_RP_PKT_PREVIEW_NV12,
            arg0: UInt32(pw),
            arg1: UInt32(ph),
            arg2: fullRange,
            arg3: UInt32(pw),
            arg4: UInt32(pw),
            payload: UnsafePointer(pack),
            payloadLen: total
        )
    }

    // MARK: - Heartbeat Timer & Immediate Static-Screen IDR Wakeup

    private func startHeartbeatTimerLocked() {
        engineQueue.setSpecific(key: Self.queueKey, value: 1)
        heartbeatTimer?.cancel()
        let timer = DispatchSource.makeTimerSource(queue: engineQueue)
        timer.schedule(deadline: .now() + .milliseconds(500), repeating: .milliseconds(500))
        timer.setEventHandler { [weak self] in
            autoreleasepool {
                guard let self else { return }
                let nowMs = kuku_rp_monotonic_ms()
                if let reg = self.mappedPtr {
                    if kuku_rp_consume_stop_request_raw(reg) != 0 {
                        self.finishGracefullyFromHostRequestLocked()
                        return
                    }
                    kuku_rp_touch_heartbeat_raw(reg, nowMs)
                } else {
                    self.ensureLoopbackConnectedLocked(nowMs: nowMs, forceAttempt: false)
                    if self.pollLoopbackControlHintsLocked() {
                        return
                    }
                    self.sendLoopbackHeartbeatLocked(state: KUKU_RP_STATE_ACTIVE)
                }
                self.servicePendingStaticIdrIfNeededLocked(nowMs: nowMs)
            }
        }
        heartbeatTimer = timer
        timer.resume()
    }

    private func servicePendingStaticIdrIfNeededLocked(nowMs: UInt64) {
        var hasPending = false
        if let reg = mappedPtr {
            var reqSeq: UInt32 = 0
            hasPending = kuku_rp_consume_idr_request_raw(reg, &reqSeq) != 0
        } else if loopbackFd < 0 {
            return
        }
        if !hasPending && !forceNextKeyframe {
            return
        }
        if let shadow = shadowPixelBuffer, nowMs >= lastFrameEncodeMs + 12 {
            let syntheticPts = CMTime(value: Int64(nowMs) * 1000, timescale: 1_000_000)
            lastFrameEncodeMs = nowMs
            forceNextKeyframe = false
            encodePixelBufferLocked(
                shadow,
                pts: syntheticPts,
                nowMs: nowMs,
                rotationDeg: shadowRotationDeg,
                forceKeyframe: true
            )
        } else {
            forceNextKeyframe = true
        }
    }

    private func finishGracefullyFromHostRequestLocked() {
        if let reg = mappedPtr {
            kuku_rp_set_state_raw(reg, KUKU_RP_STATE_STOPPED, kuku_rp_monotonic_ms())
            Self.postDarwinStateNotification()
        } else if loopbackFd >= 0 {
            sendLoopbackHeartbeatLocked(state: KUKU_RP_STATE_STOPPED)
            closeLoopbackLocked()
            Self.postDarwinStateNotification()
        }
        let err = NSError(
            domain: "com.kukuvm.remote.replaykit",
            code: 0,
            userInfo: [NSLocalizedDescriptionKey: "KuKu 远程屏幕共享已停止"]
        )
        finishBroadcastWithError(err)
    }

    private func registerDarwinNotificationsLocked() {
        if darwinObserverRegistered {
            return
        }
        let center = CFNotificationCenterGetDarwinNotifyCenter()
        let observer = Unmanaged.passUnretained(self).toOpaque()
        let callback: CFNotificationCallback = { _, obs, name, _, _ in
            guard let obs else { return }
            let handler = Unmanaged<KukuReplayKitBroadcastHandler>.fromOpaque(obs)
                .takeUnretainedValue()
            let rawName = name?.rawValue as String? ?? ""
            handler.handleDarwinWakeup(notificationName: rawName)
        }
        CFNotificationCenterAddObserver(
            center,
            observer,
            callback,
            KUKU_RP_DARWIN_NOTIFY_REQ_IDR as CFString,
            nil,
            .deliverImmediately
        )
        CFNotificationCenterAddObserver(
            center,
            observer,
            callback,
            KUKU_RP_DARWIN_NOTIFY_REQ_STOP as CFString,
            nil,
            .deliverImmediately
        )
        darwinObserverRegistered = true
    }

    private func unregisterDarwinNotificationsLocked() {
        if !darwinObserverRegistered {
            return
        }
        let center = CFNotificationCenterGetDarwinNotifyCenter()
        let observer = Unmanaged.passUnretained(self).toOpaque()
        CFNotificationCenterRemoveEveryObserver(center, observer)
        darwinObserverRegistered = false
    }

    private func handleDarwinWakeup(notificationName: String) {
        engineQueue.async { [weak self] in
            autoreleasepool {
                guard let self else { return }
                let nowMs = kuku_rp_monotonic_ms()
                if notificationName == KUKU_RP_DARWIN_NOTIFY_REQ_STOP {
                    self.finishGracefullyFromHostRequestLocked()
                    return
                }
                if let reg = self.mappedPtr {
                    if kuku_rp_consume_stop_request_raw(reg) != 0 {
                        self.finishGracefullyFromHostRequestLocked()
                        return
                    }
                } else {
                    self.ensureLoopbackConnectedLocked(nowMs: nowMs, forceAttempt: true)
                    if self.pollLoopbackControlHintsLocked() {
                        return
                    }
                }
                self.forceNextKeyframe = true
                self.servicePendingStaticIdrIfNeededLocked(nowMs: nowMs)
            }
        }
    }

    private static func postDarwinStateNotification() {
        let center = CFNotificationCenterGetDarwinNotifyCenter()
        CFNotificationCenterPostNotification(
            center,
            CFNotificationName(KUKU_RP_DARWIN_NOTIFY_STATE as CFString),
            nil,
            nil,
            true
        )
    }

    // MARK: - Compact NV12 Shadow Copy & Preview Slot

    private static func computeScaledEvenDims(srcW: Int, srcH: Int) -> (Int32, Int32) {
        var w = max(16, Double(srcW))
        var h = max(16, Double(srcH))
        let longEdge = max(w, h)
        if longEdge > Double(maxEncodedLongEdge) {
            let scale = Double(maxEncodedLongEdge) / longEdge
            w *= scale
            h *= scale
        }
        let shortEdge = min(w, h)
        if shortEdge > Double(maxEncodedShortEdge) {
            let scale = Double(maxEncodedShortEdge) / shortEdge
            w *= scale
            h *= scale
        }
        let ew = max(16, Int32(w.rounded()) & ~1)
        let eh = max(16, Int32(h.rounded()) & ~1)
        return (ew, eh)
    }

    private func ensureShadowPixelBufferLocked(width: Int32, height: Int32) -> CVPixelBuffer? {
        if let existing = shadowPixelBuffer,
           CVPixelBufferGetWidth(existing) == Int(width),
           CVPixelBufferGetHeight(existing) == Int(height) {
            return existing
        }
        shadowPixelBuffer = nil
        let attrs: [CFString: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
            kCVPixelBufferWidthKey: Int(width),
            kCVPixelBufferHeightKey: Int(height),
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
        ]
        var created: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault,
            Int(width),
            Int(height),
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            attrs as CFDictionary,
            &created
        )
        guard status == kCVReturnSuccess, let pb = created else {
            return nil
        }
        shadowPixelBuffer = pb
        return pb
    }

    @inline(__always)
    private static func mapUprightToSource(
        orientation: UInt32,
        ux: Int,
        uy: Int,
        srcW: Int,
        srcH: Int
    ) -> (Int, Int) {
        switch orientation {
        case 2: // upMirrored
            return ((srcW - 1) - ux, uy)
        case 3: // down (180°)
            return ((srcW - 1) - ux, (srcH - 1) - uy)
        case 4: // downMirrored
            return (ux, (srcH - 1) - uy)
        case 5: // leftMirrored
            return (uy, ux)
        case 6: // right (90° CW upright)
            return (uy, (srcH - 1) - ux)
        case 7: // rightMirrored
            return ((srcW - 1) - uy, (srcH - 1) - ux)
        case 8: // left (270° CW / 90° CCW upright)
            return ((srcW - 1) - uy, ux)
        default: // 1 = up
            return (ux, uy)
        }
    }

    private func copyAndScaleToShadowNV12Locked(
        src: CVImageBuffer,
        orientation: UInt32,
        nowMs: UInt64
    ) -> CVPixelBuffer? {
        guard CVPixelBufferLockBaseAddress(src, .readOnly) == kCVReturnSuccess else {
            return nil
        }
        defer {
            CVPixelBufferUnlockBaseAddress(src, .readOnly)
        }

        let srcW = CVPixelBufferGetWidth(src)
        let srcH = CVPixelBufferGetHeight(src)
        if srcW < 2 || srcH < 2 {
            return nil
        }
        let normOrient: UInt32 = (1...8).contains(orientation) ? orientation : 1
        let swapsAxes = (normOrient >= 5 && normOrient <= 8)
        let uprightSrcW = swapsAxes ? srcH : srcW
        let uprightSrcH = swapsAxes ? srcW : srcH

        let fmt = CVPixelBufferGetPixelFormatType(src)
        let (dstW32, dstH32) = Self.computeScaledEvenDims(srcW: uprightSrcW, srcH: uprightSrcH)
        let dstW = Int(dstW32)
        let dstH = Int(dstH32)

        guard let dst = ensureShadowPixelBufferLocked(width: dstW32, height: dstH32),
              CVPixelBufferLockBaseAddress(dst, []) == kCVReturnSuccess
        else {
            return nil
        }
        defer {
            CVPixelBufferUnlockBaseAddress(dst, [])
        }

        guard let dstYBase = CVPixelBufferGetBaseAddressOfPlane(dst, 0),
              let dstUVBase = CVPixelBufferGetBaseAddressOfPlane(dst, 1)
        else {
            return nil
        }
        let dstYStride = CVPixelBufferGetBytesPerRowOfPlane(dst, 0)
        let dstUVStride = CVPixelBufferGetBytesPerRowOfPlane(dst, 1)
        let dstY = dstYBase.assumingMemoryBound(to: UInt8.self)
        let dstUV = dstUVBase.assumingMemoryBound(to: UInt8.self)

        if fmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange ||
            fmt == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange {
            guard let srcYBase = CVPixelBufferGetBaseAddressOfPlane(src, 0),
                  let srcUVBase = CVPixelBufferGetBaseAddressOfPlane(src, 1)
            else {
                return nil
            }
            let srcYStride = CVPixelBufferGetBytesPerRowOfPlane(src, 0)
            let srcUVStride = CVPixelBufferGetBytesPerRowOfPlane(src, 1)
            let srcY = srcYBase.assumingMemoryBound(to: UInt8.self)
            let srcUV = srcUVBase.assumingMemoryBound(to: UInt8.self)

            if normOrient == 1 && srcW == dstW && srcH == dstH {
                for y in 0..<dstH {
                    memcpy(dstY.advanced(by: y * dstYStride), srcY.advanced(by: y * srcYStride), dstW)
                }
                for y in 0..<(dstH / 2) {
                    memcpy(dstUV.advanced(by: y * dstUVStride), srcUV.advanced(by: y * srcUVStride), dstW)
                }
            } else {
                Self.scaleAndRotateNV12Planes(
                    srcY: srcY,
                    srcYStride: srcYStride,
                    srcUV: srcUV,
                    srcUVStride: srcUVStride,
                    srcW: srcW,
                    srcH: srcH,
                    uprightSrcW: uprightSrcW,
                    uprightSrcH: uprightSrcH,
                    orientation: normOrient,
                    dstY: dstY,
                    dstYStride: dstYStride,
                    dstUV: dstUV,
                    dstUVStride: dstUVStride,
                    dstW: dstW,
                    dstH: dstH
                )
            }

            if nowMs >= lastPreviewWriteMs + Self.previewMinIntervalMs {
                let fullRange: UInt32 = (fmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange) ? 1 : 0
                if let reg = mappedPtr {
                    lastPreviewWriteMs = nowMs
                    // Publish the already-upright `dstY`/`dstUV` (`dstW × dstH`) so RGBA fallback
                    // (`kuku_ios_take_rgba_frame`) also rotates cleanly between portrait & landscape!
                    _ = kuku_rp_publish_preview_nv12_raw(
                        reg,
                        dstY,
                        dstYStride,
                        dstUV,
                        dstUVStride,
                        UInt32(dstW),
                        UInt32(dstH),
                        fullRange,
                        nowMs
                    )
                } else if loopbackFd >= 0 {
                    lastPreviewWriteMs = nowMs
                    publishPreviewNv12OverLoopbackLocked(
                        dstY: dstY,
                        dstYStride: dstYStride,
                        dstUV: dstUV,
                        dstUVStride: dstUVStride,
                        dstW: dstW,
                        dstH: dstH,
                        fullRange: fullRange
                    )
                }
            }
            return dst
        }

        if fmt == kCVPixelFormatType_32BGRA, let bgraBase = CVPixelBufferGetBaseAddress(src) {
            let bgraStride = CVPixelBufferGetBytesPerRow(src)
            let bgra = bgraBase.assumingMemoryBound(to: UInt8.self)
            Self.scaleAndRotateBgraToNV12(
                bgra: bgra,
                bgraStride: bgraStride,
                srcW: srcW,
                srcH: srcH,
                uprightSrcW: uprightSrcW,
                uprightSrcH: uprightSrcH,
                orientation: normOrient,
                dstY: dstY,
                dstYStride: dstYStride,
                dstUV: dstUV,
                dstUVStride: dstUVStride,
                dstW: dstW,
                dstH: dstH
            )
            if nowMs >= lastPreviewWriteMs + Self.previewMinIntervalMs {
                if let reg = mappedPtr {
                    lastPreviewWriteMs = nowMs
                    _ = kuku_rp_publish_preview_nv12_raw(
                        reg,
                        dstY,
                        dstYStride,
                        dstUV,
                        dstUVStride,
                        UInt32(dstW),
                        UInt32(dstH),
                        1,
                        nowMs
                    )
                } else if loopbackFd >= 0 {
                    lastPreviewWriteMs = nowMs
                    publishPreviewNv12OverLoopbackLocked(
                        dstY: dstY,
                        dstYStride: dstYStride,
                        dstUV: dstUV,
                        dstUVStride: dstUVStride,
                        dstW: dstW,
                        dstH: dstH,
                        fullRange: 1
                    )
                }
            }
            return dst
        }

        return nil
    }

    private static func scaleAndRotateNV12Planes(
        srcY: UnsafePointer<UInt8>,
        srcYStride: Int,
        srcUV: UnsafePointer<UInt8>,
        srcUVStride: Int,
        srcW: Int,
        srcH: Int,
        uprightSrcW: Int,
        uprightSrcH: Int,
        orientation: UInt32,
        dstY: UnsafeMutablePointer<UInt8>,
        dstYStride: Int,
        dstUV: UnsafeMutablePointer<UInt8>,
        dstUVStride: Int,
        dstW: Int,
        dstH: Int
    ) {
        let maxUvRow = max(0, (srcH / 2) - 1)
        let maxUvCol = max(0, (srcW & ~1) - 2)
        #if canImport(Accelerate)
        // Fast path via Accelerate vImage for upright (1), 90° CW (6), 180° (3), and 270° CW (8).
        let rotConst: UInt8? = {
            switch orientation {
            case 1: return UInt8(kRotate0DegreesClockwise)
            case 6: return UInt8(kRotate90DegreesClockwise)
            case 3: return UInt8(kRotate180DegreesClockwise)
            case 8: return UInt8(kRotate270DegreesClockwise)
            default: return nil
            }
        }()
        if let rot = rotConst, (srcW & 1) == 0, (srcH & 1) == 0, (dstW & 1) == 0, (dstH & 1) == 0 {
            let uvSrcW = srcW / 2
            let uvSrcH = srcH / 2
            let uvDstW = dstW / 2
            let uvDstH = dstH / 2
            let vOk: Bool = {
                var srcYBuf = vImage_Buffer(
                    data: UnsafeMutableRawPointer(mutating: srcY),
                    height: vImagePixelCount(srcH),
                    width: vImagePixelCount(srcW),
                    rowBytes: srcYStride
                )
                var dstYBuf = vImage_Buffer(
                    data: UnsafeMutableRawPointer(dstY),
                    height: vImagePixelCount(dstH),
                    width: vImagePixelCount(dstW),
                    rowBytes: dstYStride
                )
                var srcUvBuf = vImage_Buffer(
                    data: UnsafeMutableRawPointer(mutating: srcUV),
                    height: vImagePixelCount(uvSrcH),
                    width: vImagePixelCount(uvSrcW),
                    rowBytes: srcUVStride
                )
                var dstUvBuf = vImage_Buffer(
                    data: UnsafeMutableRawPointer(dstUV),
                    height: vImagePixelCount(uvDstH),
                    width: vImagePixelCount(uvDstW),
                    rowBytes: dstUVStride
                )
                let flags = vImage_Flags(kvImageNoFlags)
                if orientation == 1 {
                    let yErr = vImageScale_Planar8(&srcYBuf, &dstYBuf, nil, flags)
                    let uvErr = vImageScale_CbCr8(&srcUvBuf, &dstUvBuf, nil, flags)
                    return yErr == kvImageNoError && uvErr == kvImageNoError
                }
                let preW = (orientation == 6 || orientation == 8) ? dstH : dstW
                let preH = (orientation == 6 || orientation == 8) ? dstW : dstH
                let uvPreW = preW / 2
                let uvPreH = preH / 2
                let yTmpBytes = preW * preH
                let uvTmpBytes = uvPreW * uvPreH * 2
                return withUnsafeTemporaryAllocation(of: UInt8.self, capacity: yTmpBytes + uvTmpBytes) { tmp in
                    guard let base = tmp.baseAddress else { return false }
                    var scaledYBuf = vImage_Buffer(
                        data: base,
                        height: vImagePixelCount(preH),
                        width: vImagePixelCount(preW),
                        rowBytes: preW
                    )
                    var scaledUvBuf = vImage_Buffer(
                        data: base.advanced(by: yTmpBytes),
                        height: vImagePixelCount(uvPreH),
                        width: vImagePixelCount(uvPreW),
                        rowBytes: uvPreW * 2
                    )
                    let sY = vImageScale_Planar8(&srcYBuf, &scaledYBuf, nil, flags)
                    let sUv = vImageScale_CbCr8(&srcUvBuf, &scaledUvBuf, nil, flags)
                    guard sY == kvImageNoError && sUv == kvImageNoError else { return false }
                    let rY = vImageRotate90_Planar8(&scaledYBuf, &dstYBuf, rot, 16, flags)
                    // Each interleaved (Cb, Cr) pair is a 16-bit pixel (`0x8080` = neutral chroma).
                    let rUv = vImageRotate90_Planar16U(&scaledUvBuf, &dstUvBuf, rot, 0x8080, flags)
                    return rY == kvImageNoError && rUv == kvImageNoError
                }
            }()
            if vOk {
                return
            }
        }
        #endif
        withUnsafeTemporaryAllocation(of: Int.self, capacity: dstW + dstH) {
            (mapBuf: UnsafeMutableBufferPointer<Int>) -> Void in
            guard let baseMap = mapBuf.baseAddress else { return }
            let uMapX = baseMap
            let uMapY = baseMap.advanced(by: dstW)
            for x in 0..<dstW {
                uMapX[x] = min(uprightSrcW - 1, (x * uprightSrcW) / dstW)
            }
            for y in 0..<dstH {
                uMapY[y] = min(uprightSrcH - 1, (y * uprightSrcH) / dstH)
            }

            if orientation == 1 {
                for y in 0..<dstH {
                    let sy = uMapY[y]
                    let sRow = srcY.advanced(by: sy * srcYStride)
                    let dRow = dstY.advanced(by: y * dstYStride)
                    for x in 0..<dstW {
                        dRow[x] = sRow[uMapX[x]]
                    }
                }
            } else {
                for y in 0..<dstH {
                    let uy = uMapY[y]
                    let dRow = dstY.advanced(by: y * dstYStride)
                    for x in 0..<dstW {
                        let (sx, sy) = mapUprightToSource(
                            orientation: orientation,
                            ux: uMapX[x],
                            uy: uy,
                            srcW: srcW,
                            srcH: srcH
                        )
                        dRow[x] = srcY[sy * srcYStride + sx]
                    }
                }
            }

            let uvDstH = dstH / 2
            for yUv in 0..<uvDstH {
                let uy = uMapY[yUv * 2]
                let dRow = dstUV.advanced(by: yUv * dstUVStride)
                var x = 0
                while x < dstW {
                    let (sx, sy) = mapUprightToSource(
                        orientation: orientation,
                        ux: uMapX[x],
                        uy: uy,
                        srcW: srcW,
                        srcH: srcH
                    )
                    let uvRowIdx = min(maxUvRow, sy >> 1)
                    let uvColIdx = min(maxUvCol, sx & ~1)
                    let sUvRow = srcUV.advanced(by: uvRowIdx * srcUVStride)
                    dRow[x] = sUvRow[uvColIdx]
                    dRow[x + 1] = sUvRow[uvColIdx + 1]
                    x += 2
                }
            }
        }
    }

    private static func scaleAndRotateBgraToNV12(
        bgra: UnsafePointer<UInt8>,
        bgraStride: Int,
        srcW: Int,
        srcH: Int,
        uprightSrcW: Int,
        uprightSrcH: Int,
        orientation: UInt32,
        dstY: UnsafeMutablePointer<UInt8>,
        dstYStride: Int,
        dstUV: UnsafeMutablePointer<UInt8>,
        dstUVStride: Int,
        dstW: Int,
        dstH: Int
    ) {
        withUnsafeTemporaryAllocation(of: Int.self, capacity: dstW + dstH) {
            (mapBuf: UnsafeMutableBufferPointer<Int>) -> Void in
            guard let baseMap = mapBuf.baseAddress else { return }
            let uMapX = baseMap
            let uMapY = baseMap.advanced(by: dstW)
            for x in 0..<dstW {
                uMapX[x] = min(uprightSrcW - 1, (x * uprightSrcW) / dstW)
            }
            for y in 0..<dstH {
                uMapY[y] = min(uprightSrcH - 1, (y * uprightSrcH) / dstH)
            }

            for y in 0..<dstH {
                let uy = uMapY[y]
                let dYRow = dstY.advanced(by: y * dstYStride)
                let dUVRow = dstUV.advanced(by: (y >> 1) * dstUVStride)
                let writeUV = (y & 1) == 0
                for x in 0..<dstW {
                    let (sx, sy) = mapUprightToSource(
                        orientation: orientation,
                        ux: uMapX[x],
                        uy: uy,
                        srcW: srcW,
                        srcH: srcH
                    )
                    let px = bgra.advanced(by: sy * bgraStride + sx * 4)
                    let b = Int32(px[0])
                    let g = Int32(px[1])
                    let r = Int32(px[2])
                    let yRaw: Int32 = 77 * r + 150 * g + 29 * b + 128
                    dYRow[x] = UInt8(clamping: yRaw >> 8)
                    if writeUV && (x & 1) == 0 {
                        let cbRaw: Int32 = -43 * r - 85 * g + 128 * b + 128
                        let crRaw: Int32 = 128 * r - 107 * g - 21 * b + 128
                        dUVRow[x] = UInt8(clamping: (cbRaw >> 8) + 128)
                        dUVRow[x + 1] = UInt8(clamping: (crRaw >> 8) + 128)
                    }
                }
            }
        }
    }

    // MARK: - Zero-B-Frame Hardware VideoToolbox Compression -> Annex-B Ring

    private func invalidateVtSessionLocked() {
        if let session = vtSession {
            VTCompressionSessionInvalidate(session)
            vtSession = nil
        }
        vtWidth = 0
        vtHeight = 0
    }

    private func ensureVtSessionLocked(width: Int32, height: Int32) -> VTCompressionSession? {
        var preferHevc = false
        var desiredBitrate = Self.defaultBitrateBps
        if let reg = mappedPtr {
            preferHevc = kuku_rp_get_prefer_hevc(reg) != 0
            let hintBps = Int32(clamping: kuku_rp_get_target_bitrate_bps(reg))
            if hintBps >= 400_000 && hintBps <= 30_000_000 {
                desiredBitrate = hintBps
            }
        } else {
            preferHevc = loopbackPreferHevc
            desiredBitrate = loopbackTargetBitrateBps
        }

        if let existing = vtSession,
           vtWidth == width,
           vtHeight == height,
           vtIsHevc == preferHevc {
            if abs(desiredBitrate - vtBitrateBps) > 250_000 {
                applyBitrate(session: existing, bps: desiredBitrate)
                vtBitrateBps = desiredBitrate
            }
            return existing
        }

        invalidateVtSessionLocked()

        let codecType: CMVideoCodecType = preferHevc ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264
        let refcon = Unmanaged.passUnretained(self).toOpaque()
        var created: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: width,
            height: height,
            codecType: codecType,
            encoderSpecification: nil,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: Self.vtOutputCallback,
            refcon: refcon,
            compressionSessionOut: &created
        )
        guard status == noErr, let session = created else {
            return nil
        }

        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AllowOpenGOP, value: kCFBooleanFalse)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_MaxFrameDelayCount, value: 0 as CFNumber)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: 1800 as CFNumber)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, value: 30.0 as CFNumber)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_ColorPrimaries, value: kCMFormatDescriptionColorPrimaries_ITU_R_709_2)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_TransferFunction, value: kCMFormatDescriptionTransferFunction_ITU_R_709_2)
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_YCbCrMatrix, value: kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2)
        if preferHevc {
            VTSessionSetProperty(
                session,
                key: kVTCompressionPropertyKey_ProfileLevel,
                value: kVTProfileLevel_HEVC_Main_AutoLevel
            )
        } else {
            // Use Constrained Baseline (`profile_idc = 66`) on iOS 15+ (where VideoToolbox added
            // the symbol) with automatic Baseline fallback on iOS 14.x.
            var appliedProfile = false
            if #available(iOS 15.0, *) {
                appliedProfile = VTSessionSetProperty(
                    session,
                    key: kVTCompressionPropertyKey_ProfileLevel,
                    value: kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel
                ) == noErr
            }
            if !appliedProfile {
                if VTSessionSetProperty(
                    session,
                    key: kVTCompressionPropertyKey_ProfileLevel,
                    value: kVTProfileLevel_H264_Baseline_AutoLevel
                ) != noErr {
                    VTSessionSetProperty(
                        session,
                        key: kVTCompressionPropertyKey_ProfileLevel,
                        value: kVTProfileLevel_H264_Main_AutoLevel
                    )
                }
            }
        }
        applyBitrate(session: session, bps: desiredBitrate)
        VTCompressionSessionPrepareToEncodeFrames(session)

        vtSession = session
        vtWidth = width
        vtHeight = height
        vtIsHevc = preferHevc
        vtBitrateBps = desiredBitrate
        return session
    }

    private func applyBitrate(session: VTCompressionSession, bps: Int32) {
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AverageBitRate, value: bps as CFNumber)
        let burstBytesPerSec = max(196_608, Int((Int64(bps) * 45) / 100))
        let limits: [CFNumber] = [burstBytesPerSec as CFNumber, 1.0 as CFNumber]
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_DataRateLimits, value: limits as CFArray)
    }

    private func nextMonotonicPtsLocked(samplePts: CMTime, fallbackNowMs: UInt64) -> CMTime {
        var candidateUs = Int64(fallbackNowMs) * 1000
        if samplePts.isValid && samplePts.isNumeric && samplePts.timescale > 0 {
            let secs = CMTimeGetSeconds(samplePts)
            if secs.isFinite && secs > 0 {
                candidateUs = Int64((secs * 1_000_000.0).rounded())
            }
        }
        if candidateUs <= lastVtPtsUs {
            candidateUs = lastVtPtsUs + 1000
        }
        lastVtPtsUs = candidateUs
        return CMTime(value: candidateUs, timescale: 1_000_000)
    }

    private func encodePixelBufferLocked(
        _ pixelBuffer: CVPixelBuffer,
        pts: CMTime,
        nowMs: UInt64,
        rotationDeg: UInt32,
        forceKeyframe: Bool
    ) {
        let width = Int32(CVPixelBufferGetWidth(pixelBuffer))
        let height = Int32(CVPixelBufferGetHeight(pixelBuffer))
        guard let session = ensureVtSessionLocked(width: width, height: height) else {
            return
        }
        currentFrameRotationDeg = rotationDeg
        let monoPts = nextMonotonicPtsLocked(samplePts: pts, fallbackNowMs: nowMs)
        var frameProps: CFDictionary?
        if forceKeyframe {
            frameProps = [kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue] as CFDictionary
        }
        var infoFlags = VTEncodeInfoFlags()
        let encSt = VTCompressionSessionEncodeFrame(
            session,
            imageBuffer: pixelBuffer,
            presentationTimeStamp: monoPts,
            duration: .invalid,
            frameProperties: frameProps,
            sourceFrameRefcon: nil,
            infoFlagsOut: &infoFlags
        )
        if encSt == noErr {
            VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
        }
    }

    private static let vtOutputCallback: VTCompressionOutputCallback = {
        outputCallbackRefCon, _, status, _, sampleBuffer in
        guard status == noErr,
              let refCon = outputCallbackRefCon,
              let sbuf = sampleBuffer,
              CMSampleBufferDataIsReady(sbuf)
        else {
            return
        }
        autoreleasepool {
            let handler = Unmanaged<KukuReplayKitBroadcastHandler>.fromOpaque(refCon)
                .takeUnretainedValue()
            handler.handleCompressedSampleBuffer(sbuf)
        }
    }

    private func handleCompressedSampleBuffer(_ sampleBuffer: CMSampleBuffer) {
        guard (mappedPtr != nil || loopbackFd >= 0),
              let fmt = CMSampleBufferGetFormatDescription(sampleBuffer),
              let blockBuf = CMSampleBufferGetDataBuffer(sampleBuffer)
        else {
            return
        }

        var isKeyframe = true
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false)
            as? [[CFString: Any]],
           let first = attachments.first,
           let notSync = first[kCMSampleAttachmentKey_NotSync] as? Bool,
           notSync {
            isKeyframe = false
        }

        let dims = CMVideoFormatDescriptionGetDimensions(fmt)
        let outW = UInt32(max(0, dims.width))
        let outH = UInt32(max(0, dims.height))
        if outW == 0 || outH == 0 {
            return
        }

        let subType = CMFormatDescriptionGetMediaSubType(fmt)
        let isHevc = (subType == kCMVideoCodecType_HEVC)

        var paramCount: Int = 0
        var nalHeaderLen: Int32 = 4
        let psStatus: OSStatus = isHevc
            ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                fmt,
                parameterSetIndex: 0,
                parameterSetPointerOut: nil,
                parameterSetSizeOut: nil,
                parameterSetCountOut: &paramCount,
                nalUnitHeaderLengthOut: &nalHeaderLen
            )
            : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                fmt,
                parameterSetIndex: 0,
                parameterSetPointerOut: nil,
                parameterSetSizeOut: nil,
                parameterSetCountOut: &paramCount,
                nalUnitHeaderLengthOut: &nalHeaderLen
            )
        if isKeyframe && (psStatus != noErr || paramCount == 0) {
            isKeyframe = false
        }
        let naluLenBytes = (psStatus == noErr && nalHeaderLen >= 1 && nalHeaderLen <= 4)
            ? Int(nalHeaderLen)
            : 4

        var totalLen: Int = 0
        var lenAtOffset: Int = 0
        var dataPtr: UnsafeMutablePointer<CChar>?
        guard CMBlockBufferGetDataPointer(
            blockBuf,
            atOffset: 0,
            lengthAtOffsetOut: &lenAtOffset,
            totalLengthOut: &totalLen,
            dataPointerOut: &dataPtr
        ) == kCMBlockBufferNoErr, totalLen > 0
        else {
            return
        }

        os_unfair_lock_lock(&scratchLock)
        defer {
            os_unfair_lock_unlock(&scratchLock)
        }

        guard let outBuf = annexBScratch, annexBScratchCap > 0 else {
            return
        }

        var pos: Int = 0
        let startCode: [UInt8] = [0, 0, 0, 1]

        if isKeyframe && psStatus == noErr {
            for idx in 0..<paramCount {
                var pPtr: UnsafePointer<UInt8>?
                var pLen: Int = 0
                let itemSt: OSStatus = isHevc
                    ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                        fmt,
                        parameterSetIndex: idx,
                        parameterSetPointerOut: &pPtr,
                        parameterSetSizeOut: &pLen,
                        parameterSetCountOut: nil,
                        nalUnitHeaderLengthOut: nil
                    )
                    : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fmt,
                        parameterSetIndex: idx,
                        parameterSetPointerOut: &pPtr,
                        parameterSetSizeOut: &pLen,
                        parameterSetCountOut: nil,
                        nalUnitHeaderLengthOut: nil
                    )
                if itemSt == noErr, let validPtr = pPtr, pLen > 0 {
                    if pos + 4 + pLen > annexBScratchCap {
                        return
                    }
                    _ = startCode.withUnsafeBytes { raw in
                        memcpy(outBuf.advanced(by: pos), raw.baseAddress!, 4)
                    }
                    pos += 4
                    memcpy(outBuf.advanced(by: pos), validPtr, pLen)
                    pos += pLen
                }
            }
        }

        let copyNalus = { (avccBase: UnsafePointer<UInt8>) -> Bool in
            var offset = 0
            while offset + naluLenBytes <= totalLen {
                var naluLen = 0
                for b in 0..<naluLenBytes {
                    naluLen = (naluLen << 8) | Int(avccBase[offset + b])
                }
                offset += naluLenBytes
                if naluLen <= 0 || offset + naluLen > totalLen {
                    break
                }
                if pos + 4 + naluLen > self.annexBScratchCap {
                    return false
                }
                _ = startCode.withUnsafeBytes { raw in
                    memcpy(outBuf.advanced(by: pos), raw.baseAddress!, 4)
                }
                pos += 4
                memcpy(outBuf.advanced(by: pos), avccBase.advanced(by: offset), naluLen)
                pos += naluLen
                offset += naluLen
            }
            return pos > 0
        }

        let ok: Bool
        if lenAtOffset >= totalLen, let contiguous = dataPtr {
            ok = contiguous.withMemoryRebound(to: UInt8.self, capacity: totalLen) { ptr in
                copyNalus(ptr)
            }
        } else {
            let tempBuf = UnsafeMutablePointer<UInt8>.allocate(capacity: totalLen)
            defer { tempBuf.deallocate() }
            guard CMBlockBufferCopyDataBytes(
                blockBuf,
                atOffset: 0,
                dataLength: totalLen,
                destination: tempBuf
            ) == kCMBlockBufferNoErr else {
                return
            }
            ok = copyNalus(UnsafePointer(tempBuf))
        }

        guard ok, pos > 0, pos <= Int(KUKU_RP_SLOT_PAYLOAD_CAP) else {
            return
        }

        let codecCode = isHevc ? KUKU_RP_CODEC_HEVC : KUKU_RP_CODEC_H264
        let kfFlag: UInt32 = isKeyframe ? 1 : 0
        if let reg = mappedPtr {
            _ = kuku_rp_publish_annexb_raw(
                reg,
                outBuf,
                UInt32(pos),
                outW,
                outH,
                codecCode,
                kfFlag,
                currentFrameRotationDeg,
                kuku_rp_monotonic_ms()
            )
        } else if loopbackFd >= 0 {
            _ = writeLoopbackPacketLocked(
                pktType: KUKU_RP_PKT_ANNEXB_FRAME,
                arg0: outW,
                arg1: outH,
                arg2: codecCode,
                arg3: kfFlag,
                arg4: currentFrameRotationDeg,
                payload: UnsafePointer(outBuf),
                payloadLen: pos
            )
        }
    }

    private static func extractSampleOrientation(from sampleBuffer: CMSampleBuffer) -> UInt32 {
        #if canImport(ImageIO)
        if let rawNum = CMGetAttachment(
            sampleBuffer,
            key: RPVideoSampleOrientationKey as CFString,
            attachmentModeOut: nil
        ) as? NSNumber {
            let v = rawNum.uint32Value
            if (1...8).contains(v) {
                return v
            }
        }
        #endif
        return 1
    }
}

#endif
