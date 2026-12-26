package com.kukuvm.remote.agent

import android.util.Log

/**
 * Zero-copy, zero-JSON direct JNI bridge between Android foreground services
 * ([KukuMediaProjectionService], [KukuAccessibilityService]) and Rust `LocalAgentHostBackend`.
 *
 * Eliminates Tauri `run_mobile_plugin` Base64 + JSON + UI-thread reflection overhead and works at
 * full native speed even when `MainActivity` is stopped in the background while controlling
 * third-party Android apps.
 */
object KukuNativeBridge {
    private const val TAG = "KukuNativeBridge"

    @Volatile
    private var loaded = false

    init {
        ensureLoaded()
    }

    @JvmStatic
    fun ensureLoaded(): Boolean {
        if (loaded) return true
        synchronized(this) {
            if (loaded) return true
            return try {
                System.loadLibrary("kuku_remote_app_lib")
                nativeRegisterBridgeClass()
                loaded = true
                true
            } catch (t: Throwable) {
                Log.w(TAG, "Native library not ready yet: ${t.message}")
                false
            }
        }
    }

    @JvmStatic
    fun onEncodedFrame(
        width: Int,
        height: Int,
        rotationDeg: Int,
        isKeyframe: Boolean,
        isHevc: Boolean,
        annexB: ByteArray,
    ): Boolean {
        if (!ensureLoaded() || annexB.isEmpty()) return false
        return try {
            nativeOnEncodedFrame(width, height, rotationDeg, isKeyframe, isHevc, annexB)
            true
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    fun onRgbaFrame(
        width: Int,
        height: Int,
        rotationDeg: Int,
        rgba: ByteArray,
    ): Boolean {
        if (!ensureLoaded() || rgba.isEmpty() || width <= 0 || height <= 0) return false
        return try {
            nativeOnRgbaFrame(width, height, rotationDeg, rgba)
            true
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    fun pushAudioPcm16(samples: ShortArray): Boolean {
        if (!ensureLoaded() || samples.isEmpty()) return false
        return try {
            nativePushAudioPcm16(samples)
            true
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    fun onAudioPcm24k(pcmBytes: ByteArray): Boolean {
        if (!ensureLoaded() || pcmBytes.isEmpty()) return false
        return try {
            nativeOnAudioPcm24k(pcmBytes)
            true
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    fun onAgentStatus(
        capturing: Boolean,
        a11yGranted: Boolean,
        screenOff: Boolean,
        batteryPercent: Int,
        charging: Boolean,
        maxRefreshHz: Int = 120,
    ) {
        if (!ensureLoaded()) return
        try {
            nativeOnAgentStatus(
                capturing,
                a11yGranted,
                screenOff,
                batteryPercent,
                charging,
                maxRefreshHz.coerceIn(30, 120),
            )
        } catch (_: Throwable) {
        }
    }

    // =========================================================================
    // Direct Rust -> Kotlin Fast Callbacks (Invoked via cached JNI jmethodIDs)
    // =========================================================================

    @JvmStatic
    fun dispatchTouchFromNative(
        pointerId: Int,
        actionCode: Int,
        normX: Float,
        normY: Float,
    ): Boolean {
        return runCatching {
            val svc = KukuAccessibilityService.instance ?: return false
            val phase = when (actionCode) {
                0 -> PointerPhase.DOWN
                1 -> PointerPhase.MOVE
                2 -> PointerPhase.UP
                else -> PointerPhase.CANCEL
            }
            svc.dispatchNormalizedTouch(pointerId, phase, normX, normY)
        }.getOrDefault(false)
    }

    @JvmStatic
    fun dispatchWheelScrollFromNative(
        anchorNormX: Float,
        anchorNormY: Float,
        deltaNormX: Float,
        deltaNormY: Float,
    ): Boolean {
        return runCatching {
            val svc = KukuAccessibilityService.instance ?: return false
            svc.dispatchNormalizedWheelScroll(anchorNormX, anchorNormY, deltaNormX, deltaNormY)
        }.getOrDefault(false)
    }

    @JvmStatic
    fun performGlobalNavFromNative(actionCode: Int): Boolean {
        return runCatching {
            val svc = KukuAccessibilityService.instance ?: return false
            when (actionCode) {
                0 -> svc.performNav(GlobalNavAction.BACK)
                1 -> svc.performNav(GlobalNavAction.HOME)
                2 -> svc.performNav(GlobalNavAction.RECENTS)
                3 -> svc.performNav(GlobalNavAction.LOCK_SCREEN)
                4 -> svc.adjustSystemVolume(1)
                5 -> svc.adjustSystemVolume(-1)
                6 -> svc.wakeDeviceScreen()
                7 -> svc.performNav(GlobalNavAction.NOTIFICATIONS)
                else -> false
            }
        }.getOrDefault(false)
    }

    @JvmStatic
    fun requestKeyframeFromNative() {
        runCatching {
            KukuMediaProjectionService.requestSyncFrame()
        }
    }

    @JvmStatic
    fun updateBitrateFromNative(bitrateBps: Int) {
        runCatching {
            KukuMediaProjectionService.setBitrate(bitrateBps)
        }
    }

    @JvmStatic
    fun updateStreamShapeFromNative(maxShortEdge: Int, fps: Int, useHevcCode: Int) {
        runCatching {
            val maxEdgeOpt = if (maxShortEdge >= 0) maxShortEdge else null
            val fpsOpt = if (fps > 0) fps else null
            val hevcOpt = when (useHevcCode) {
                0 -> false
                1 -> true
                else -> null
            }
            KukuMediaProjectionService.setStreamShape(maxEdgeOpt, fpsOpt, hevcOpt)
        }
    }

    @JvmStatic
    fun showSessionSafetyNoticeFromNative(
        level: String,
        title: String,
        body: String,
        requireAck: Boolean,
    ) {
        showSessionSafetyNoticeFromNative(level, title, body, requireAck, false, "")
    }

    @JvmStatic
    fun showSessionSafetyNoticeFromNative(
        level: String,
        title: String,
        body: String,
        requireAck: Boolean,
        allowDontRemind: Boolean,
        peerKey: String,
    ) {
        runCatching {
            KukuAccessibilityService.showSessionSafetyNotice(
                level,
                title,
                body,
                requireAck,
                allowDontRemind,
                peerKey,
            )
        }
    }

    @JvmStatic
    fun clearSessionSafetyNoticeFromNative() {
        runCatching {
            KukuAccessibilityService.clearSessionSafetyNotice()
        }
    }

    @JvmStatic
    fun setPrivacyShieldEnabledFromNative(enabled: Boolean) {
        runCatching {
            SensitiveAppPrivacyShield.setEnabled(enabled)
            KukuAccessibilityService.refreshShieldState()
        }
    }

    @JvmStatic
    fun setCaptureModeFromNative(useH264: Boolean) {
        runCatching {
            KukuMediaProjectionService.setCaptureMode(useH264)
        }
    }

    @JvmStatic
    fun syncRemoteGuardStateFromNative(
        activeCount: Int,
        controllerName: String,
        activityLabel: String,
        overlayMode: String,
        privacyShieldEnabled: Boolean,
        standbyActive: Boolean,
        pendingRequestId: String,
        pendingClientName: String,
        pendingClientPlatform: String,
        pendingExpiresAtMs: Long,
    ) {
        runCatching {
            SensitiveAppPrivacyShield.setEnabled(privacyShieldEnabled)
            KukuAccessibilityService.updateRemoteGuardState(
                count = activeCount,
                controllerName = controllerName,
                activityLabel = activityLabel,
                overlayMode = overlayMode,
                standbyActive = standbyActive,
                pendingRequestId = pendingRequestId,
                pendingClientName = pendingClientName,
                pendingClientPlatform = pendingClientPlatform,
                pendingExpiresAtMs = pendingExpiresAtMs,
            )
            KukuMediaProjectionService.updateLiveSessionNotice(
                activeCount,
                controllerName,
                activityLabel,
            )
        }
    }

    @JvmStatic
    fun setH264Active(active: Boolean) {
        if (!ensureLoaded()) return
        try {
            nativeSetH264Active(active)
        } catch (_: Throwable) {
        }
    }

    // =========================================================================
    // JNI Exports Implemented in `kuku-remote/src-tauri/src/agent_host.rs`
    // =========================================================================

    @JvmStatic
    private external fun nativeRegisterBridgeClass()

    @JvmStatic
    private external fun nativeOnEncodedFrame(
        width: Int,
        height: Int,
        rotationDeg: Int,
        isKeyframe: Boolean,
        isHevc: Boolean,
        annexB: ByteArray,
    )

    @JvmStatic
    private external fun nativeOnRgbaFrame(
        width: Int,
        height: Int,
        rotationDeg: Int,
        rgba: ByteArray,
    )

    @JvmStatic
    private external fun nativePushAudioPcm16(samples: ShortArray)

    @JvmStatic
    private external fun nativeOnAudioPcm24k(pcmBytes: ByteArray)

    @JvmStatic
    private external fun nativeOnAgentStatus(
        capturing: Boolean,
        a11yGranted: Boolean,
        screenOff: Boolean,
        batteryPercent: Int,
        charging: Boolean,
        maxRefreshHz: Int,
    )

    @JvmStatic
    private external fun nativeSetH264Active(active: Boolean)
}
