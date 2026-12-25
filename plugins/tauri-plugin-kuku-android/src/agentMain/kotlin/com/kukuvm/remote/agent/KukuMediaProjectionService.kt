package com.kukuvm.remote.agent

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.Image
import android.media.ImageReader
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.Surface
import android.view.WindowManager
import androidx.core.content.ContextCompat
import com.kukuvm.remote.LanMulticastLockManager
import java.nio.ByteBuffer
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * Encoded H.264 / HEVC Annex-B access unit produced by Android hardware [MediaCodec].
 */
data class EncodedAndroidH264Frame(
    val seq: Long,
    val width: Int,
    val height: Int,
    val keyframe: Boolean,
    val isHevc: Boolean,
    val annexB: ByteArray,
)

/**
 * Foreground MediaProjection service for low-latency hardware video encoding + live session notice.
 *
 * Dual-mode capture pipeline:
 * - **Hardware Video Mode (default)**: Single `VirtualDisplay` renders directly onto
 *   `MediaCodec.createInputSurface()` (`video/avc` or `video/hevc`, `COLOR_FormatSurface`,
 *   0 B-frames, low latency, up to 120Hz, zero CPU pixel readback) producing Annex-B NALUs
 *   with SPS/PPS/VPS guaranteed on every IDR keyframe.
 * - **RGBA Fallback Mode**: Reuses the existing `VirtualDisplay` via `setSurface(imageReader.surface)`
 *   without recreating `MediaProjection` when raw RGBA snapshots are requested.
 */
class KukuMediaProjectionService : Service() {

    private val captureLifecycleLock = Any()
    private val captureStopping = AtomicBoolean(false)
    @Volatile
    private var projection: MediaProjection? = null
    private var mediaProjectionCallback: MediaProjection.Callback? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var imageReader: ImageReader? = null
    @Volatile
    private var mediaCodec: MediaCodec? = null
    private var codecInputSurface: Surface? = null
    @Volatile
    private var captureThread: HandlerThread? = null
    @Volatile
    private var captureHandler: Handler? = null
    private var encoderDrainThread: Thread? = null
    private val encoderGeneration = AtomicLong(0L)
    @Volatile
    private var activeEncoderSessionRunning: AtomicBoolean? = null
    private var rgbaScratchBuffer: ByteArray? = null
    private var rowScratchBuffer: ByteArray? = null
    private val audioCtrlLock = Any()
    @Volatile
    private var audioCtrlThread: HandlerThread? = null
    @Volatile
    private var audioCtrlHandler: Handler? = null
    private val audioStateLock = Any()
    @Volatile
    private var audioRecord: AudioRecord? = null
    private var audioCaptureThread: Thread? = null
    private val audioReleasedFlags = java.util.Collections.synchronizedMap(java.util.WeakHashMap<AudioRecord, AtomicBoolean>())
    private var displayListener: DisplayManager.DisplayListener? = null
    private var screenStateReceiver: BroadcastReceiver? = null
    private val userRequestedStop = AtomicBoolean(false)
    private val seqAtScreenOn = AtomicLong(0L)
    private val litVclSequence = AtomicLong(0L)
    private val postWakeRetryCount = AtomicInteger(0)
    private val lastActiveSessionCount = AtomicInteger(0)
    private val sessionWakeLockMutex = Any()
    private var sessionScreenWakeLock: PowerManager.WakeLock? = null
    private var screenWakePulseLock: PowerManager.WakeLock? = null
    private val lastWakePulseAtMs = AtomicLong(0L)

    @Volatile
    private var currentWidth: Int = 720

    @Volatile
    private var currentHeight: Int = 1280

    @Volatile
    private var currentDpi: Int = 320

    @Volatile
    private var lastRequestedWidth: Int = 720

    @Volatile
    private var lastRequestedHeight: Int = 1280

    @Volatile
    private var lastRequestedDpi: Int = 320

    @Volatile
    private var cachedSpsPps: ByteArray? = null

    private val runningEncoder = AtomicBoolean(false)
    private val h264RuntimeStalled = AtomicBoolean(false)
    private val lastVclEmittedAtMs = AtomicLong(0L)
    private val lastStaticNudgeAtMs = AtomicLong(0L)

    private fun shouldUseH264ForSession(): Boolean =
        preferH264.get() && !h264RuntimeStalled.get()

    @Volatile
    private var captureStartedAtMs: Long = 0L

    @Volatile
    private var lastObservedRotation: Int = -1

    private fun currentActiveSessionCount(): Int =
        maxOf(lastActiveSessionCount.get(), KukuAccessibilityService.activeSessionCount())

    @Suppress("DEPRECATION")
    private fun ensureSessionScreenAwake(
        activeCount: Int,
        forceWakeup: Boolean = false,
        holdSessionLock: Boolean = true,
    ) {
        if (activeCount <= 0 || captureStopping.get()) {
            releaseSessionScreenWakeLock()
            return
        }
        if (explicitRemoteScreenLockActive && !forceWakeup) {
            return
        }
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return
        val displayOn = isDisplayInteractiveAndOn()
        if (!displayOn && !forceWakeup) {
            return
        }
        val needBrightWakeup = forceWakeup
        synchronized(sessionWakeLockMutex) {
            if (captureStopping.get()) {
                releaseSessionScreenWakeLockLocked()
                return
            }
            if (needBrightWakeup) {
                val now = SystemClock.uptimeMillis()
                val prevPulse = lastWakePulseAtMs.get()
                val existingPulse = screenWakePulseLock
                if (existingPulse?.isHeld != true || now - prevPulse >= 1_000L) {
                    lastWakePulseAtMs.set(now)
                    runCatching {
                        val pulse = existingPulse ?: pm.newWakeLock(
                            PowerManager.SCREEN_BRIGHT_WAKE_LOCK or
                                PowerManager.ACQUIRE_CAUSES_WAKEUP or
                                PowerManager.ON_AFTER_RELEASE,
                            "kuku:remote_session_wakeup",
                        ).apply {
                            setReferenceCounted(false)
                        }.also { screenWakePulseLock = it }
                        pulse.acquire(WAKEUP_PULSE_TIMEOUT_MS)
                    }
                }
            }
            if (holdSessionLock) {
                runCatching {
                    val hold = sessionScreenWakeLock ?: pm.newWakeLock(
                        PowerManager.SCREEN_DIM_WAKE_LOCK or PowerManager.ON_AFTER_RELEASE,
                        "kuku:remote_session_screen_hold",
                    ).apply {
                        setReferenceCounted(false)
                    }.also { sessionScreenWakeLock = it }
                    hold.acquire(SESSION_SCREEN_WAKELOCK_TIMEOUT_MS)
                }
            }
        }
    }

    private fun releaseSessionScreenWakeLock() {
        synchronized(sessionWakeLockMutex) {
            releaseSessionScreenWakeLockLocked()
        }
    }

    private fun releaseSessionScreenWakeLockLocked() {
        val hold = sessionScreenWakeLock
        sessionScreenWakeLock = null
        runCatching {
            if (hold?.isHeld == true) {
                hold.release()
            }
        }
        val pulse = screenWakePulseLock
        screenWakePulseLock = null
        runCatching {
            if (pulse?.isHeld == true) {
                pulse.release()
            }
        }
    }

    private val postWakeSyncNudgeRunnable = Runnable {
        if (!capturing.get() || captureStopping.get() || !runningEncoder.get()) return@Runnable
        if (!isDisplayInteractiveAndOn()) return@Runnable
        pushNativeAgentStatus(true)
        requestSyncFrameInternal(wakeIfScreenOff = false)
    }

    private fun schedulePostWakeRecoverRetry(delayMs: Long) {
        val handler = captureHandler ?: return
        handler.removeCallbacks(postWakeRecoverRunnable)
        handler.postDelayed(postWakeRecoverRunnable, delayMs)
    }

    private fun schedulePostWakeEncoderRecovery(immediateSyncIfOn: Boolean = false) {
        val handler = captureHandler ?: return
        seqAtScreenOn.set(litVclSequence.get())
        postWakeRetryCount.set(0)
        handler.removeCallbacks(postWakeSyncNudgeRunnable)
        handler.removeCallbacks(postWakeRecoverRunnable)
        if (immediateSyncIfOn) {
            handler.post { requestSyncFrameInternal(wakeIfScreenOff = false) }
        } else {
            handler.postDelayed(postWakeSyncNudgeRunnable, 180L)
        }
        handler.postDelayed(postWakeRecoverRunnable, 550L)
    }

    private val postWakeRecoverRunnable = Runnable {
        if (!capturing.get() || captureStopping.get() || !runningEncoder.get()) return@Runnable
        if (!isDisplayInteractiveAndOn()) {
            if (explicitRemoteScreenLockActive) {
                return@Runnable
            }
            val activeSessions = currentActiveSessionCount()
            if (activeSessions > 0 && postWakeRetryCount.incrementAndGet() <= 3) {
                ensureSessionScreenAwake(activeSessions, forceWakeup = true)
                captureHandler?.postDelayed(postWakeSyncNudgeRunnable, 150L)
                schedulePostWakeRecoverRetry(450L)
            }
            return@Runnable
        }
        pushNativeAgentStatus(true)
        if (litVclSequence.get() == seqAtScreenOn.get()) {
            Log.i(TAG, "Post-wake MediaCodec recovery: rebuilding encoder onto existing VirtualDisplay")
            if (preferH264.get()) {
                h264RuntimeStalled.set(false)
            }
            reconfigureSurfaceImmediate(currentWidth, currentHeight, currentDpi, shouldUseH264ForSession())
        }
    }

    private fun isDisplayInteractiveAndOn(): Boolean {
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        if (pm != null && !pm.isInteractive) return false
        val dm = getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        val disp = dm?.getDisplay(Display.DEFAULT_DISPLAY)
        return disp == null || disp.state == Display.STATE_ON
    }

    private fun reconfigureIfBoundsChanged() {
        if (!capturing.get() || !isDisplayInteractiveAndOn()) return
        val (newW, newH, newDpi) = computeEvenCaptureBounds()
        if (newW != lastRequestedWidth || newH != lastRequestedHeight || newDpi != lastRequestedDpi) {
            lastShapeReconfigMs = SystemClock.uptimeMillis()
            h264RuntimeStalled.set(false)
            reconfigureSurfaceImmediate(newW, newH, newDpi, shouldUseH264ForSession())
        }
    }

    private fun scheduleRotationChecks(handler: Handler? = captureHandler) {
        handler ?: return
        handler.removeCallbacks(rotationReconfigRunnable)
        handler.removeCallbacks(settledRotationReconfigRunnable)
        handler.postDelayed(rotationReconfigRunnable, 80L)
        handler.postDelayed(settledRotationReconfigRunnable, 320L)
    }

    private val rotationReconfigRunnable = Runnable {
        reconfigureIfBoundsChanged()
    }

    private val settledRotationReconfigRunnable = Runnable {
        reconfigureIfBoundsChanged()
    }

    private val deferredShapeReconfigRunnable = Runnable {
        if (!capturing.get() || !isDisplayInteractiveAndOn()) return@Runnable
        val (newW, newH, newDpi) = computeEvenCaptureBounds()
        val boundsChanged = newW != lastRequestedWidth || newH != lastRequestedHeight || newDpi != lastRequestedDpi
        if (boundsChanged) {
            h264RuntimeStalled.set(false)
        }
        val wantH264 = shouldUseH264ForSession()
        if (boundsChanged || h264Active.get() != wantH264) {
            lastShapeReconfigMs = SystemClock.uptimeMillis()
            reconfigureSurfaceImmediate(newW, newH, newDpi, wantH264)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_DISCONNECT_SESSIONS -> {
                KukuAccessibilityService.triggerEmergencyDisconnect("notification_disconnect")
                updateNoticeInternal(0, "", "")
                return START_NOT_STICKY
            }

            ACTION_STOP_CAPTURE -> {
                userRequestedStop.set(true)
                KukuAccessibilityService.triggerEmergencyDisconnect("notification_stop_button")
                stopCaptureInternal()
                stopSelf()
                return START_NOT_STICKY
            }

            ACTION_START_CAPTURE -> {
                val resultCode = intent.getIntExtra(EXTRA_RESULT_CODE, Int.MIN_VALUE)
                val dataIntent: Intent? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    intent.getParcelableExtra(EXTRA_DATA_INTENT, Intent::class.java)
                } else {
                    @Suppress("DEPRECATION")
                    intent.getParcelableExtra(EXTRA_DATA_INTENT)
                }
                if (resultCode == Int.MIN_VALUE || dataIntent == null) {
                    if (!capturing.get()) {
                        runCatching {
                            ensureNotificationChannel()
                            val fallbackNotice = buildAntiSpyNotification(
                                activeCount = 0,
                                peerLabel = null,
                                activityLabel = null,
                            )
                            startForeground(NOTIFICATION_ID, fallbackNotice)
                        }
                        runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
                        stopSelf()
                    }
                    return START_NOT_STICKY
                }

                ensureNotificationChannel()
                val notice = buildAntiSpyNotification(
                    activeCount = 0,
                    peerLabel = intent.getStringExtra(EXTRA_PEER_LABEL),
                    activityLabel = null,
                )
                try {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                        startForeground(
                            NOTIFICATION_ID,
                            notice,
                            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
                        )
                    } else {
                        startForeground(NOTIFICATION_ID, notice)
                    }
                } catch (t: Throwable) {
                    Log.w(TAG, "startForeground(MEDIA_PROJECTION) rejected by OS: ${t.message}")
                    stopSelf()
                    return START_NOT_STICKY
                }

                val dm = resources.displayMetrics
                val defaultW = (dm.widthPixels.coerceAtLeast(360)) and -2
                val defaultH = (dm.heightPixels.coerceAtLeast(640)) and -2
                val defaultDpi = dm.densityDpi.coerceAtLeast(160)
                val width = (intent.getIntExtra(EXTRA_WIDTH, defaultW).coerceIn(320, 4096)) and -2
                val height = (intent.getIntExtra(EXTRA_HEIGHT, defaultH).coerceIn(320, 4096)) and -2
                val dpi = intent.getIntExtra(EXTRA_DPI, defaultDpi).coerceIn(120, 640)

                startCaptureInternal(resultCode, dataIntent, width, height, dpi)
            }
        }
        return START_NOT_STICKY
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (!capturing.get() || !isDisplayInteractiveAndOn()) return
        val dm = getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        val disp = dm?.getDisplay(Display.DEFAULT_DISPLAY)
        if (disp != null) {
            val rot = runCatching { disp.rotation }.getOrNull()
            if (rot != null && rot != lastObservedRotation) {
                Log.d(TAG, "onConfigurationChanged rotation $lastObservedRotation -> $rot")
                lastObservedRotation = rot
                capturedContentState = null
            }
        }
        scheduleRotationChecks()
    }

    override fun onDestroy() {
        lastActiveSessionCount.set(0)
        releaseSessionScreenWakeLock()
        stopCaptureInternal()
        shutdownAudioCtrlThread()
        super.onDestroy()
    }

    private fun ensureAudioCtrlHandler(): Handler? {
        if (captureStopping.get()) return null
        audioCtrlHandler?.let { existing ->
            val t = audioCtrlThread
            if (t != null && t.isAlive) return existing
        }
        synchronized(audioCtrlLock) {
            if (captureStopping.get()) return null
            audioCtrlHandler?.let { existing ->
                val t = audioCtrlThread
                if (t != null && t.isAlive) return existing
            }
            val t = HandlerThread("kuku-audio-capture-ctrl", Process.THREAD_PRIORITY_AUDIO).apply {
                start()
            }
            val h = Handler(t.looper)
            audioCtrlThread = t
            audioCtrlHandler = h
            return h
        }
    }

    private fun postToAudioCtrl(action: () -> Unit) {
        if (captureStopping.get()) return
        val h = runCatching { ensureAudioCtrlHandler() }.getOrNull() ?: return
        if (Thread.currentThread() === audioCtrlThread) {
            action()
        } else {
            h.post(action)
        }
    }

    private fun postToAudioCtrlIfAlive(action: () -> Unit): Boolean {
        val h: Handler?
        val t: HandlerThread?
        synchronized(audioCtrlLock) {
            h = audioCtrlHandler
            t = audioCtrlThread
        }
        return if (h != null && t != null && t.isAlive) {
            if (Thread.currentThread() === t) {
                action()
            } else {
                h.post(action)
            }
            true
        } else {
            false
        }
    }

    private fun shutdownAudioCtrlThread() {
        val oldThread: HandlerThread?
        val oldHandler: Handler?
        synchronized(audioCtrlLock) {
            oldThread = audioCtrlThread
            oldHandler = audioCtrlHandler
            audioCtrlThread = null
            audioCtrlHandler = null
        }
        if (oldHandler != null && oldThread != null && oldThread.isAlive) {
            if (Thread.currentThread() === oldThread) {
                stopAudioPlaybackCaptureOnly()
                oldThread.quitSafely()
            } else {
                val latch = CountDownLatch(1)
                val posted = oldHandler.post {
                    try {
                        stopAudioPlaybackCaptureOnly()
                    } finally {
                        oldThread.quitSafely()
                        latch.countDown()
                    }
                }
                if (posted) {
                    runCatching { latch.await(400L, TimeUnit.MILLISECONDS) }
                } else {
                    oldThread.quitSafely()
                }
            }
        } else {
            stopAudioPlaybackCaptureOnly()
            oldThread?.quitSafely()
        }
    }

    private fun abortForegroundStartup() {
        stopCaptureInternal()
        runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
        stopSelf()
    }

    private fun startCaptureInternal(
        resultCode: Int,
        dataIntent: Intent,
        width: Int,
        height: Int,
        dpi: Int,
    ) {
        stopCaptureInternal()
        captureStopping.set(false)
        h264RuntimeStalled.set(false)
        userRequestedStop.set(false)
        cancelReauthRequiredNotification()
        val manager = getSystemService(MediaProjectionManager::class.java) ?: run {
            abortForegroundStartup()
            return
        }
        val mediaProjection = try {
            manager.getMediaProjection(resultCode, dataIntent)
        } catch (t: Throwable) {
            Log.w(TAG, "getMediaProjection failed: ${t.message}")
            null
        } ?: run {
            abortForegroundStartup()
            return
        }
        val thread = HandlerThread("kuku-media-projection", Process.THREAD_PRIORITY_DISPLAY).apply { start() }
        val handler = Handler(thread.looper)

        val reqW = width and -2
        val reqH = height and -2
        lastRequestedWidth = reqW
        lastRequestedHeight = reqH
        lastRequestedDpi = dpi
        currentWidth = reqW
        currentHeight = reqH
        currentDpi = dpi
        projection = mediaProjection
        captureThread = thread
        captureHandler = handler
        activeService = this

        val callback = object : MediaProjection.Callback() {
            override fun onStop() {
                if (projection !== mediaProjection) return
                val unexpected = !userRequestedStop.get()
                KukuAccessibilityService.triggerEmergencyDisconnect("media_projection_stopped")
                stopCaptureInternal()
                if (unexpected) {
                    postReauthRequiredNotification()
                }
                stopSelf()
            }

            override fun onCapturedContentResize(width: Int, height: Int) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return
                if (projection !== mediaProjection || !capturing.get()) return
                if (width > 0 && height > 0) {
                    val dm = getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
                    val rot = runCatching { dm?.getDisplay(Display.DEFAULT_DISPLAY)?.rotation }.getOrNull() ?: -1
                    capturedContentState = CapturedContentState(width, height, rot)
                    scheduleRotationChecks(handler)
                }
            }
        }
        mediaProjectionCallback = callback
        mediaProjection.registerCallback(callback, handler)

        val surface = setupActiveCaptureSurface(currentWidth, currentHeight, shouldUseH264ForSession())
            ?: run {
                abortForegroundStartup()
                return
            }

        val display = try {
            mediaProjection.createVirtualDisplay(
                "kuku-remote-capture",
                currentWidth,
                currentHeight,
                currentDpi,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                surface,
                null,
                handler,
            )
        } catch (t: Throwable) {
            Log.w(TAG, "createVirtualDisplay failed: ${t.message}")
            null
        } ?: run {
            abortForegroundStartup()
            return
        }
        virtualDisplay = display
        captureStartedAtMs = SystemClock.uptimeMillis()
        lastShapeReconfigMs = captureStartedAtMs
        capturing.set(true)
        LanMulticastLockManager.acquireForService(applicationContext, SERVICE_MULTICAST_KEY)
        pushNativeAgentStatus(true)
        registerDisplayRotationWatcher(handler)
        registerScreenStateWatcher()
        val initialSessions = currentActiveSessionCount()
        if (initialSessions > 0 && !explicitRemoteScreenLockActive) {
            ensureSessionScreenAwake(initialSessions)
        }
        postToAudioCtrl { ensureAudioPlaybackCaptureStarted() }
    }

    private fun registerScreenStateWatcher() {
        if (screenStateReceiver != null) return
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                if (!capturing.get()) return
                when (intent?.action) {
                    Intent.ACTION_SCREEN_OFF -> {
                        val handler = captureHandler
                        handler?.removeCallbacks(rotationReconfigRunnable)
                        handler?.removeCallbacks(settledRotationReconfigRunnable)
                        handler?.removeCallbacks(deferredShapeReconfigRunnable)
                        handler?.removeCallbacks(postWakeSyncNudgeRunnable)
                        handler?.removeCallbacks(postWakeRecoverRunnable)
                        postToAudioCtrl { stopAudioPlaybackCaptureOnly() }
                        pushNativeAgentStatus(capturing.get())
                    }
                    Intent.ACTION_SCREEN_ON, Intent.ACTION_USER_PRESENT -> {
                        explicitRemoteScreenLockActive = false
                        pushNativeAgentStatus(capturing.get())
                        val activeSessions = currentActiveSessionCount()
                        if (activeSessions > 0) {
                            ensureSessionScreenAwake(activeSessions)
                            postToAudioCtrl { ensureAudioPlaybackCaptureStarted() }
                        }
                        schedulePostWakeEncoderRecovery(immediateSyncIfOn = true)
                    }
                }
            }
        }
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_USER_PRESENT)
        }
        runCatching {
            ContextCompat.registerReceiver(this, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
            screenStateReceiver = receiver
        }
    }

    private fun pushNativeAgentStatus(isCapturingNow: Boolean) {
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        val bm = getSystemService(Context.BATTERY_SERVICE) as? BatteryManager
        val batteryPct = bm?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
            ?.takeIf { it in 0..100 } ?: -1
        val maxHz = queryMaxDisplayRefreshHz(this)
        KukuNativeBridge.onAgentStatus(
            capturing = isCapturingNow,
            a11yGranted = KukuAccessibilityService.isConnected() || KukuAccessibilityService.instance != null,
            screenOff = pm?.isInteractive == false,
            batteryPercent = batteryPct,
            charging = bm?.isCharging == true,
            maxRefreshHz = maxHz,
        )
    }

    /**
     * Optional zero-crash Android 10+ (API 29+) internal system audio capture (`AudioPlaybackCapture`).
     * Strictly guarded by `ContextCompat.checkSelfPermission(..., RECORD_AUDIO)` and explicit
     * `SecurityException | IllegalArgumentException | UnsupportedOperationException` handlers so a
     * denied runtime mic permission or restricted OEM audio policy never interrupts video capture.
     */
    private fun ensureAudioPlaybackCaptureStarted() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        if (!capturing.get() || captureStopping.get()) return
        if (KukuAccessibilityService.activeSessionCount() <= 0) return
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val mediaProjection = projection ?: return

        val staleRecord: AudioRecord?
        val staleThread: Thread?
        synchronized(audioStateLock) {
            if (audioRecord != null && audioCaptureThread?.isAlive == true) {
                return
            }
            staleRecord = audioRecord
            staleThread = audioCaptureThread
            audioRecord = null
            audioCaptureThread = null
            audioActive.set(false)
        }
        if (staleRecord != null) {
            runCatching { staleRecord.stop() }
        }
        staleThread?.interrupt()
        if (staleThread != null && staleThread !== Thread.currentThread()) {
            runCatching { staleThread.join(250L) }
        }
        if (staleRecord != null && (staleThread == null || !staleThread.isAlive)) {
            if (audioReleasedFlags[staleRecord]?.compareAndSet(false, true) != false) {
                runCatching { staleRecord.release() }
            }
        }

        if (!capturing.get() || captureStopping.get() || KukuAccessibilityService.activeSessionCount() <= 0) {
            return
        }
        synchronized(audioStateLock) {
            if (audioRecord != null && audioCaptureThread?.isAlive == true) {
                return
            }

            var createdRecord: AudioRecord? = null
            try {
                val pbCfg = AudioPlaybackCaptureConfiguration.Builder(mediaProjection)
                    .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                    .addMatchingUsage(AudioAttributes.USAGE_GAME)
                    .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                    .excludeUid(Process.myUid())
                    .build()
                val fmt = AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(24_000)
                    .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                    .build()
                val minBuf = AudioRecord.getMinBufferSize(
                    24_000,
                    AudioFormat.CHANNEL_IN_STEREO,
                    AudioFormat.ENCODING_PCM_16BIT,
                ).coerceAtLeast(1920 * 4)
                val rec = AudioRecord.Builder()
                    .setAudioFormat(fmt)
                    .setBufferSizeInBytes(minBuf)
                    .setAudioPlaybackCaptureConfig(pbCfg)
                    .build()
                createdRecord = rec
                if (rec.state != AudioRecord.STATE_INITIALIZED) {
                    runCatching { rec.release() }
                    return
                }
                rec.startRecording()
                if (rec.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                    runCatching { rec.stop() }
                    runCatching { rec.release() }
                    return
                }
                val releasedFlag = AtomicBoolean(false)
                audioReleasedFlags[rec] = releasedFlag
                audioRecord = rec
                audioActive.set(true)
                val t = Thread({
                    runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO) }
                    // 480 stereo frames * 2 channels = 960 signed 16-bit samples (20ms @ 24_000 Hz)
                    val frameShorts = ShortArray(960)
                    try {
                        while (capturing.get() && audioRecord === rec) {
                            var offset = 0
                            var broken = false
                            while (offset < frameShorts.size && capturing.get()) {
                                val n = try {
                                    rec.read(
                                        frameShorts,
                                        offset,
                                        frameShorts.size - offset,
                                        AudioRecord.READ_BLOCKING,
                                    )
                                } catch (_: Throwable) {
                                    -1
                                }
                                if (n <= 0) {
                                    broken = true
                                    break
                                }
                                offset += n
                            }
                            if (broken) break
                            if (!KukuNativeBridge.pushAudioPcm16(frameShorts)) {
                                val fallbackLe = ByteArray(frameShorts.size * 2)
                                var bi = 0
                                for (s in frameShorts) {
                                    val v = s.toInt()
                                    fallbackLe[bi] = (v and 0xff).toByte()
                                    fallbackLe[bi + 1] = ((v ushr 8) and 0xff).toByte()
                                    bi += 2
                                }
                                enqueueAudioPcm24k(fallbackLe)
                            }
                        }
                    } finally {
                        if (audioRecord === rec) {
                            audioActive.set(false)
                        }
                        if (releasedFlag.compareAndSet(false, true)) {
                            runCatching { rec.release() }
                        }
                    }
                }, "kuku-audio-playback-cap")
                t.isDaemon = true
                t.start()
                audioCaptureThread = t
            } catch (e: SecurityException) {
                Log.w(TAG, "AudioPlaybackCapture denied by OS security policy: ${e.message}")
                createdRecord?.let { runCatching { it.release() } }
            } catch (e: IllegalArgumentException) {
                Log.w(TAG, "AudioPlaybackCapture unsupported format/config: ${e.message}")
                createdRecord?.let { runCatching { it.release() } }
            } catch (e: UnsupportedOperationException) {
                Log.w(TAG, "AudioPlaybackCapture unsupported on this device: ${e.message}")
                createdRecord?.let { runCatching { it.release() } }
            } catch (t: Throwable) {
                Log.w(TAG, "AudioPlaybackCapture skipped cleanly: ${t.message}")
                createdRecord?.let { runCatching { it.release() } }
            }
        }
    }

    private fun registerDisplayRotationWatcher(handler: Handler) {
        val dm = getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager ?: return
        lastObservedRotation = runCatching { dm.getDisplay(Display.DEFAULT_DISPLAY)?.rotation }.getOrNull() ?: -1
        val listener = object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) {}
            override fun onDisplayRemoved(displayId: Int) {}
            override fun onDisplayChanged(displayId: Int) {
                if (displayId != Display.DEFAULT_DISPLAY || !capturing.get()) return
                if (!isDisplayInteractiveAndOn()) return
                val rot = runCatching { dm.getDisplay(Display.DEFAULT_DISPLAY)?.rotation }.getOrNull()
                if (rot != null && rot != lastObservedRotation) {
                    Log.d(TAG, "Display rotation changed $lastObservedRotation -> $rot")
                    lastObservedRotation = rot
                    capturedContentState = null
                }
                scheduleRotationChecks(handler)
            }
        }
        dm.registerDisplayListener(listener, handler)
        displayListener = listener
    }

    private fun computeEvenCaptureBounds(): Triple<Int, Int, Int> {
        return computeCaptureBoundsForContext(this, targetMaxShortEdge.get())
    }

    private fun setupActiveCaptureSurface(width: Int, height: Int, useH264: Boolean): Surface? {
        if (useH264) {
            val hw = runCatching { startHardwareVideoEncoder(width, height, preferHevc.get()) }.getOrNull()
            if (hw != null) {
                currentWidth = width
                currentHeight = height
                h264Active.set(true)
                KukuNativeBridge.setH264Active(true)
                return hw
            }
            val alignW = (width and -16).coerceAtLeast(368)
            val alignH = (height and -16).coerceAtLeast(368)
            if (alignW != width || alignH != height) {
                Log.w(TAG, "HW encoder failed for ${width}x${height}; retrying 16px-aligned ${alignW}x${alignH}")
                val hwAligned = runCatching { startHardwareVideoEncoder(alignW, alignH, preferHevc.get()) }.getOrNull()
                if (hwAligned != null) {
                    currentWidth = alignW
                    currentHeight = alignH
                    h264Active.set(true)
                    KukuNativeBridge.setH264Active(true)
                    return hwAligned
                }
            }
            currentWidth = alignW
            currentHeight = alignH
            Log.w(TAG, "Falling back to RGBA ImageReader capture for ${currentWidth}x${currentHeight}")
            h264Active.set(false)
            KukuNativeBridge.setH264Active(false)
            return runCatching { startImageReaderCapture(currentWidth, currentHeight) }.getOrNull()
        }
        h264Active.set(false)
        KukuNativeBridge.setH264Active(false)
        return runCatching { startImageReaderCapture(width, height) }.getOrNull()
    }

    private fun reconfigureSurfaceForSize(width: Int, height: Int, useH264: Boolean) {
        val handler = captureHandler ?: return
        val dpi = currentDpi
        if (useH264) {
            h264RuntimeStalled.set(false)
        }
        if (Thread.currentThread() !== captureThread) {
            handler.post {
                reconfigureSurfaceImmediate(width, height, dpi, useH264)
            }
        } else {
            reconfigureSurfaceImmediate(width, height, dpi, useH264)
        }
    }

    private fun reconfigureSurfaceImmediate(width: Int, height: Int, dpi: Int, useH264: Boolean) {
        synchronized(captureLifecycleLock) {
            if (!capturing.get() || captureStopping.get()) return
            val vd = virtualDisplay ?: return
            if (useH264) {
                h264RuntimeStalled.set(false)
            }
            // Android 14/15+ rule: NEVER recreate MediaProjection or call createVirtualDisplay twice!
            // Detach the surface from the existing VirtualDisplay BEFORE releasing the old encoder
            // so SurfaceFlinger never queues buffers into an abandoned BufferQueue during rotation.
            runCatching { vd.surface = null }
            stopEncoderAndReaderOnly(notifyH264Inactive = !useH264)
            val reqW = (width.coerceAtLeast(360)) and -2
            val reqH = (height.coerceAtLeast(360)) and -2
            val reqDpi = dpi.coerceIn(120, 640)
            currentWidth = reqW
            currentHeight = reqH
            currentDpi = reqDpi
            var newSurface: Surface? = setupActiveCaptureSurface(currentWidth, currentHeight, useH264)
            if (newSurface == null) {
                val alignW = (currentWidth and -16).coerceAtLeast(368)
                val alignH = (currentHeight and -16).coerceAtLeast(368)
                if (alignW != currentWidth || alignH != currentHeight) {
                    currentWidth = alignW
                    currentHeight = alignH
                }
                Log.w(TAG, "Falling back to RGBA ImageReader capture for ${currentWidth}x${currentHeight}")
                h264Active.set(false)
                KukuNativeBridge.setH264Active(false)
                newSurface = runCatching { startImageReaderCapture(currentWidth, currentHeight) }.getOrNull()
            }
            val finalSurface = newSurface ?: run {
                if (useH264) {
                    h264Active.set(false)
                    KukuNativeBridge.setH264Active(false)
                }
                lastRequestedWidth = 0
                lastRequestedHeight = 0
                lastRequestedDpi = 0
                return
            }
            val attachResult = runCatching {
                vd.resize(currentWidth, currentHeight, currentDpi)
                vd.surface = finalSurface
            }
            if (attachResult.isFailure) {
                Log.w(TAG, "VirtualDisplay resize/attach failed", attachResult.exceptionOrNull())
                stopEncoderAndReaderOnly(notifyH264Inactive = true)
                lastRequestedWidth = 0
                lastRequestedHeight = 0
                lastRequestedDpi = 0
                return
            }
            lastRequestedWidth = reqW
            lastRequestedHeight = reqH
            lastRequestedDpi = reqDpi
            val syncDelayMs = if (lastVclEmittedAtMs.get() > 0L) 60L else 300L
            captureHandler?.postDelayed({ requestSyncFrameInternal() }, syncDelayMs)
        }
    }

    private fun startHardwareVideoEncoder(width: Int, height: Int, tryHevc: Boolean): Surface? {
        if (tryHevc) {
            val hevcSurface = tryStartCodecByMime(MediaFormat.MIMETYPE_VIDEO_HEVC, width, height, isHevc = true)
            if (hevcSurface != null) {
                return hevcSurface
            }
        }
        return tryStartCodecByMime(MediaFormat.MIMETYPE_VIDEO_AVC, width, height, isHevc = false)
    }

    private fun selectAvcLevel(width: Int, height: Int, fps: Int): Int {
        val mbPerFrame = ((width + 15) / 16) * ((height + 15) / 16)
        val mbPerSec = mbPerFrame.toLong() * fps.coerceAtLeast(1).toLong()
        return when {
            mbPerFrame <= 3_600 && mbPerSec <= 108_000L -> MediaCodecInfo.CodecProfileLevel.AVCLevel31
            mbPerFrame <= 8_192 && mbPerSec <= 245_760L -> MediaCodecInfo.CodecProfileLevel.AVCLevel4
            mbPerFrame <= 8_704 && mbPerSec <= 522_240L -> MediaCodecInfo.CodecProfileLevel.AVCLevel42
            mbPerFrame <= 22_080 && mbPerSec <= 589_824L -> MediaCodecInfo.CodecProfileLevel.AVCLevel5
            mbPerFrame <= 36_864 && mbPerSec <= 983_040L -> MediaCodecInfo.CodecProfileLevel.AVCLevel51
            else -> MediaCodecInfo.CodecProfileLevel.AVCLevel52
        }
    }

    private fun clampEncoderFpsForCodec(codec: MediaCodec, mime: String, width: Int, height: Int, desiredFps: Int): Int {
        val base = desiredFps.coerceIn(15, 120)
        val upperSupported = runCatching {
            codec.codecInfo
                .getCapabilitiesForType(mime)
                ?.videoCapabilities
                ?.getSupportedFrameRatesFor(width, height)
                ?.upper
                ?.toInt()
        }.getOrNull()
        return if (upperSupported != null && upperSupported >= 15) {
            base.coerceAtMost(upperSupported.coerceAtMost(120))
        } else {
            base
        }
    }

    private fun selectAvcProfileAndLevel(
        codec: MediaCodec,
        mime: String,
        width: Int,
        height: Int,
        fps: Int,
    ): Pair<Int, Int> {
        val rawLevel = selectAvcLevel(width, height, fps)
        val desiredLevel = rawLevel.coerceAtLeast(MediaCodecInfo.CodecProfileLevel.AVCLevel41)
        val profileLevels = runCatching {
            codec.codecInfo.getCapabilitiesForType(mime)?.profileLevels
        }.getOrNull()
        val candidates = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            intArrayOf(
                MediaCodecInfo.CodecProfileLevel.AVCProfileHigh,
                MediaCodecInfo.CodecProfileLevel.AVCProfileMain,
                MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline,
            )
        } else {
            intArrayOf(MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
        }
        if (!profileLevels.isNullOrEmpty()) {
            for (cand in candidates) {
                val maxLevel = profileLevels
                    .asSequence()
                    .filter { it.profile == cand }
                    .maxOfOrNull { it.level } ?: 0
                if (maxLevel >= desiredLevel) {
                    return cand to desiredLevel
                }
            }
            for (cand in candidates) {
                val maxLevel = profileLevels
                    .asSequence()
                    .filter { it.profile == cand }
                    .maxOfOrNull { it.level } ?: 0
                if (maxLevel >= MediaCodecInfo.CodecProfileLevel.AVCLevel41) {
                    return cand to desiredLevel.coerceAtMost(maxLevel)
                }
            }
            for (cand in candidates) {
                val maxLevel = profileLevels
                    .asSequence()
                    .filter { it.profile == cand }
                    .maxOfOrNull { it.level } ?: 0
                if (maxLevel >= MediaCodecInfo.CodecProfileLevel.AVCLevel31) {
                    return cand to rawLevel.coerceAtMost(maxLevel)
                }
                if (maxLevel > 0) {
                    // Guard against bogus vendor capability tables (e.g. MTK C2 reporting only AVCLevel1)
                    return cand to rawLevel
                }
            }
        }
        return MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline to rawLevel
    }

    private fun selectBaselineLevelForCodec(
        codec: MediaCodec,
        mime: String,
        width: Int,
        height: Int,
        fps: Int,
    ): Int {
        val rawLevel = selectAvcLevel(width, height, fps)
        val maxBaseLevel = runCatching {
            codec.codecInfo
                .getCapabilitiesForType(mime)
                ?.profileLevels
                ?.asSequence()
                ?.filter { it.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline }
                ?.maxOfOrNull { it.level }
        }.getOrNull() ?: 0
        return if (maxBaseLevel >= MediaCodecInfo.CodecProfileLevel.AVCLevel31) {
            rawLevel.coerceAtMost(maxBaseLevel)
        } else {
            rawLevel
        }
    }

    private fun selectHevcProfileAndLevel(
        codec: MediaCodec,
        mime: String,
        width: Int,
        height: Int,
    ): Pair<Int, Int> {
        val pixels = width.toLong() * height.toLong()
        val desiredLevel = when {
            pixels > 2_228_224L -> MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel5
            pixels > 552_960L -> MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel4
            else -> MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel31
        }
        val maxMainLevel = runCatching {
            codec.codecInfo
                .getCapabilitiesForType(mime)
                ?.profileLevels
                ?.asSequence()
                ?.filter { it.profile == MediaCodecInfo.CodecProfileLevel.HEVCProfileMain }
                ?.maxOfOrNull { it.level }
        }.getOrNull() ?: 0
        val chosenLevel = if (maxMainLevel > 0) desiredLevel.coerceAtMost(maxMainLevel) else desiredLevel
        return MediaCodecInfo.CodecProfileLevel.HEVCProfileMain to chosenLevel
    }

    private fun applyLowLatencyVideoFlags(
        fmt: MediaFormat,
        bps: Int,
        maxFps: Int,
        includeSyncHeaderPrepend: Boolean,
        includeZeroLatencyKey: Boolean = true,
        skipMtkLowLatency: Boolean = false,
        includeMaxBFramesZero: Boolean = true,
    ) {
        fmt.setInteger(
            MediaFormat.KEY_COLOR_FORMAT,
            MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
        )
        fmt.setInteger(MediaFormat.KEY_BIT_RATE, bps)
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE, maxFps)
        fmt.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
        // 60s GOP eliminates periodic IDR bandwidth spikes on 3M–5M relays; recovery uses PARAMETER_KEY_REQUEST_SYNC_FRAME.
        fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 60)
        fmt.setInteger(MediaFormat.KEY_PRIORITY, 0)
        fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, maxFps)
        fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        runCatching { fmt.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED) }
        runCatching {
            fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
        }
        if (includeZeroLatencyKey && !skipMtkLowLatency) {
            runCatching { fmt.setInteger(MediaFormat.KEY_LATENCY, 0) }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            if (includeMaxBFramesZero) {
                fmt.setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            }
            if (includeSyncHeaderPrepend) {
                fmt.setInteger(MediaFormat.KEY_PREPEND_HEADER_TO_SYNC_FRAMES, 1)
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && !skipMtkLowLatency) {
            fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        }
        // Vendor hardware low-latency keys (skipped on MediaTek C2/OMX so c2.mtk.avc/hevc never choke or reset level)
        if (!skipMtkLowLatency) {
            fmt.setInteger("vendor.qti-ext-enc-low-latency.enable", 1)
            fmt.setInteger("vendor.rtc-ext-enc-low-latency.enable", 1)
            fmt.setInteger("vendor.mtk-ext-venc-low-latency.enable", 1)
            fmt.setInteger("vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req", 1)
        }
    }

    private fun tryStartCodecByMime(mime: String, width: Int, height: Int, isHevc: Boolean): Surface? {
        val codec = runCatching { MediaCodec.createEncoderByType(mime) }.getOrNull() ?: return null
        return try {
            val codecName = runCatching { codec.name }.getOrNull().orEmpty()
            val lowerCodecName = codecName.lowercase(Locale.ROOT)
            val isMtkCodec = lowerCodecName.startsWith("c2.mtk.") || lowerCodecName.startsWith("omx.mtk.")
            val desiredFps = targetFps.get().coerceIn(15, 120)
            val maxFps = clampEncoderFpsForCodec(codec, mime, width, height, desiredFps)
            val bps = targetBitrateBps.get().coerceIn(400_000, 50_000_000)

            val avcProfileAndLevel = if (!isHevc) {
                selectAvcProfileAndLevel(codec, mime, width, height, maxFps)
            } else {
                null
            }
            val hevcProfileAndLevel = if (isHevc) {
                selectHevcProfileAndLevel(codec, mime, width, height)
            } else {
                null
            }
            var configuredKeyLevel = 0
            var configTier = "primary"
            fun tryConfigureAndStart(tier: String, keyLevel: Int, fmt: MediaFormat): Surface? {
                var surf: Surface? = null
                return try {
                    codec.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                    surf = codec.createInputSurface()
                    codec.start()
                    configuredKeyLevel = keyLevel
                    configTier = tier
                    surf
                } catch (_: Throwable) {
                    runCatching { surf?.release() }
                    runCatching { codec.reset() }
                    null
                }
            }

            var primaryKeyLevel = 0
            val primaryFmt = MediaFormat.createVideoFormat(mime, width, height).apply {
                val isBaselinePrimary = !isHevc &&
                    avcProfileAndLevel?.first == MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline
                applyLowLatencyVideoFlags(
                    this,
                    bps,
                    maxFps,
                    includeSyncHeaderPrepend = true,
                    includeZeroLatencyKey = !isMtkCodec,
                    skipMtkLowLatency = isMtkCodec,
                    includeMaxBFramesZero = !isBaselinePrimary,
                )
                if (avcProfileAndLevel != null) {
                    setInteger(MediaFormat.KEY_PROFILE, avcProfileAndLevel.first)
                    setInteger(MediaFormat.KEY_LEVEL, avcProfileAndLevel.second)
                    primaryKeyLevel = avcProfileAndLevel.second
                } else if (hevcProfileAndLevel != null) {
                    runCatching {
                        setInteger(MediaFormat.KEY_PROFILE, hevcProfileAndLevel.first)
                        setInteger(MediaFormat.KEY_LEVEL, hevcProfileAndLevel.second)
                        primaryKeyLevel = hevcProfileAndLevel.second
                    }
                }
            }

            var surface: Surface? = tryConfigureAndStart("primary", primaryKeyLevel, primaryFmt)
            if (surface == null && !isHevc) {
                val baseLevel = selectBaselineLevelForCodec(codec, mime, width, height, maxFps)
                val baselineFmt = MediaFormat.createVideoFormat(mime, width, height).apply {
                    applyLowLatencyVideoFlags(
                        this,
                        bps,
                        maxFps,
                        includeSyncHeaderPrepend = !isMtkCodec,
                        includeZeroLatencyKey = false,
                        skipMtkLowLatency = isMtkCodec,
                        includeMaxBFramesZero = false,
                    )
                    setInteger(
                        MediaFormat.KEY_PROFILE,
                        MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline,
                    )
                    setInteger(
                        MediaFormat.KEY_LEVEL,
                        baseLevel,
                    )
                }
                surface = tryConfigureAndStart("baseline", baseLevel, baselineFmt)
            }
            if (surface == null) {
                val noProfileFmt = MediaFormat.createVideoFormat(mime, width, height).apply {
                    applyLowLatencyVideoFlags(
                        this,
                        bps,
                        maxFps,
                        includeSyncHeaderPrepend = true,
                        includeZeroLatencyKey = false,
                        skipMtkLowLatency = isMtkCodec,
                    )
                }
                surface = tryConfigureAndStart("no_profile", 0, noProfileFmt)
            }
            if (surface == null) {
                val compatFmt = MediaFormat.createVideoFormat(mime, width, height).apply {
                    applyLowLatencyVideoFlags(
                        this,
                        bps,
                        maxFps,
                        includeSyncHeaderPrepend = false,
                        includeZeroLatencyKey = false,
                        skipMtkLowLatency = isMtkCodec,
                    )
                }
                surface = tryConfigureAndStart("compat", 0, compatFmt)
            }
            if (surface == null) {
                val bareMinimalFmt = MediaFormat.createVideoFormat(mime, width, height).apply {
                    setInteger(
                        MediaFormat.KEY_COLOR_FORMAT,
                        MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
                    )
                    setInteger(MediaFormat.KEY_BIT_RATE, bps)
                    setInteger(MediaFormat.KEY_FRAME_RATE, maxFps.coerceAtMost(30))
                    setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
                    setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
                }
                surface = tryConfigureAndStart("minimal", 0, bareMinimalFmt)
            }
            if (surface == null) {
                runCatching { codec.release() }
                return null
            }

            Log.i(
                TAG,
                "MediaCodec started: codecName=$codecName mime=$mime ${width}x${height} fps=$maxFps bps=$bps keyLevel=$configuredKeyLevel tier=$configTier isMtkCodec=$isMtkCodec",
            )
            cachedSpsPps = null
            lastVclEmittedAtMs.set(0L)
            val gen = encoderGeneration.incrementAndGet()
            val sessionRunning = AtomicBoolean(true)
            activeEncoderSessionRunning = sessionRunning
            mediaCodec = codec
            codecInputSurface = surface
            runningEncoder.set(true)

            val drain = Thread({
                drainMediaCodecLoop(
                    codec,
                    gen,
                    sessionRunning,
                    width,
                    height,
                    isHevc,
                    codecName,
                    mime,
                    configuredKeyLevel,
                )
            }, "kuku-mediacodec-drain")
            drain.isDaemon = true
            drain.start()
            encoderDrainThread = drain
            captureHandler?.postDelayed({
                if (encoderGeneration.get() == gen) {
                    requestSyncFrameInternal()
                }
            }, 100L)
            surface
        } catch (_: Throwable) {
            runCatching { codec.release() }
            null
        }
    }

    private fun extractCsdFromOutputFormat(fmt: MediaFormat): ByteArray? {
        val parts = ArrayList<ByteArray>(3)
        var total = 0
        for (key in arrayOf("csd-0", "csd-1", "csd-2")) {
            val bb = runCatching { fmt.getByteBuffer(key) }.getOrNull() ?: continue
            val dup = bb.duplicate()
            val rem = dup.remaining()
            if (rem > 0) {
                val arr = ByteArray(rem)
                dup.get(arr)
                parts.add(arr)
                total += rem
            }
        }
        if (total == 0) return null
        val merged = ByteArray(total)
        var pos = 0
        for (p in parts) {
            System.arraycopy(p, 0, merged, pos, p.size)
            pos += p.size
        }
        return merged
    }

    private fun drainMediaCodecLoop(
        codec: MediaCodec,
        gen: Long,
        sessionRunning: AtomicBoolean,
        width: Int,
        height: Int,
        isHevc: Boolean,
        codecName: String,
        mime: String,
        keyLevel: Int,
    ) {
        runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
        val info = MediaCodec.BufferInfo()
        val startedAtMs = SystemClock.uptimeMillis()
        var drainScratch = ByteArray(128 * 1024)
        var emittedAnyVcl = false
        var nudged = false
        while (sessionRunning.get() && encoderGeneration.get() == gen && runningEncoder.get()) {
            val outIndex = try {
                codec.dequeueOutputBuffer(info, 5_000L)
            } catch (_: Throwable) {
                break
            }
            if (outIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                runCatching { codec.outputFormat }
                    .getOrNull()
                    ?.let { fmt ->
                        extractCsdFromOutputFormat(fmt)?.let { csd ->
                            cachedSpsPps = csd
                        }
                    }
                if (sessionRunning.get() && encoderGeneration.get() == gen && !emittedAnyVcl) {
                    val elapsedMs = SystemClock.uptimeMillis() - startedAtMs
                    if (!nudged && elapsedMs >= 1_500L) {
                        nudged = true
                        captureHandler?.post {
                            if (capturing.get() && encoderGeneration.get() == gen && runningEncoder.get()) {
                                requestSyncFrameInternal()
                            }
                        }
                    } else if (elapsedMs >= 4_000L) {
                        triggerH264RuntimeStallFallback(gen, startedAtMs)
                        break
                    }
                }
                continue
            }
            if (outIndex >= 0) {
                try {
                    val buf = codec.getOutputBuffer(outIndex)
                    if (buf != null &&
                        info.offset >= 0 &&
                        info.size > 0 &&
                        info.offset.toLong() + info.size.toLong() <= buf.capacity().toLong()
                    ) {
                        buf.position(info.offset)
                        buf.limit(info.offset + info.size)
                        val chunkLen = info.size
                        if (chunkLen > drainScratch.size) {
                            var nextSize = drainScratch.size.coerceAtLeast(1024)
                            while (nextSize < chunkLen) {
                                nextSize = if (nextSize <= Int.MAX_VALUE / 2) nextSize * 2 else chunkLen
                            }
                            drainScratch = ByteArray(nextSize)
                        }
                        buf.get(drainScratch, 0, chunkLen)

                        val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                        if (isConfig) {
                            cachedSpsPps = drainScratch.copyOf(chunkLen)
                        } else {
                            val isFirstFrame = !emittedAnyVcl
                            val isKey = ((info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0) || isFirstFrame
                            emittedAnyVcl = true
                            lastVclEmittedAtMs.set(SystemClock.uptimeMillis())
                            if (isDisplayInteractiveAndOn()) {
                                litVclSequence.incrementAndGet()
                            }
                            val payload = if (isKey) {
                                val hasInlinePs = containsParameterSets(drainScratch, isHevc, chunkLen)
                                if (hasInlinePs && cachedSpsPps == null) {
                                    extractLeadingParameterSets(drainScratch, isHevc, chunkLen)?.let { ps ->
                                        cachedSpsPps = ps
                                    }
                                }
                                val csd = cachedSpsPps
                                if (!hasInlinePs && csd != null && csd.isNotEmpty()) {
                                    ByteArray(csd.size + chunkLen).also { out ->
                                        System.arraycopy(csd, 0, out, 0, csd.size)
                                        System.arraycopy(drainScratch, 0, out, csd.size, chunkLen)
                                    }
                                } else {
                                    drainScratch.copyOf(chunkLen)
                                }
                            } else {
                                drainScratch.copyOf(chunkLen)
                            }
                            if (isFirstFrame) {
                                Log.i(
                                    TAG,
                                    "First encoded frame: codecName=$codecName mime=$mime ${width}x${height} keyLevel=$keyLevel firstFrameBytes=${payload.size}",
                                )
                            }
                            dispatchEncodedAccessUnit(width, height, isKey, isHevc, payload)
                        }
                    }
                } catch (t: Throwable) {
                    Log.w(TAG, "MediaCodec drain output failed: ${t.message}")
                    break
                } finally {
                    runCatching { codec.releaseOutputBuffer(outIndex, false) }
                }
            } else if (sessionRunning.get() && encoderGeneration.get() == gen && !emittedAnyVcl) {
                val elapsedMs = SystemClock.uptimeMillis() - startedAtMs
                if (!nudged && elapsedMs >= 1_500L) {
                    nudged = true
                    captureHandler?.post {
                        if (capturing.get() && encoderGeneration.get() == gen && runningEncoder.get()) {
                            requestSyncFrameInternal()
                        }
                    }
                } else if (elapsedMs >= 4_000L) {
                    triggerH264RuntimeStallFallback(gen, startedAtMs)
                    break
                }
            }
        }
    }

    private fun triggerH264RuntimeStallFallback(gen: Long, startedAtMs: Long) {
        if (encoderGeneration.get() != gen || captureStopping.get() || !capturing.get()) return
        if (!isDisplayInteractiveAndOn()) return
        val elapsedMs = SystemClock.uptimeMillis() - startedAtMs
        if (h264RuntimeStalled.compareAndSet(false, true)) {
            Log.w(
                TAG,
                "MediaCodec 0-frame stall watchdog triggered after ${elapsedMs}ms; switching VirtualDisplay to RGBA ImageReader",
            )
            captureHandler?.post {
                if (capturing.get() && !captureStopping.get() && encoderGeneration.get() == gen) {
                    reconfigureSurfaceImmediate(currentWidth, currentHeight, currentDpi, useH264 = false)
                }
            }
        }
    }

    private fun dispatchEncodedAccessUnit(
        width: Int,
        height: Int,
        isKey: Boolean,
        isHevc: Boolean,
        payload: ByteArray,
    ) {
        if (SensitiveAppPrivacyShield.isShieldActive()) {
            cachedLatestIdr = null
            return
        }
        if (isKey && (cachedLatestIdr == null || isDisplayInteractiveAndOn())) {
            cachedLatestIdr = EncodedAndroidH264Frame(
                seq = h264Sequence.get() + 1L,
                width = width,
                height = height,
                keyframe = true,
                isHevc = isHevc,
                annexB = payload,
            )
        }
        if (!KukuNativeBridge.onEncodedFrame(width, height, 0, isKey, isHevc, payload)) {
            enqueueH264Frame(width, height, isKey, isHevc, payload)
        } else {
            latestWidth = width
            latestHeight = height
            h264Sequence.incrementAndGet()
        }
    }

    private fun findAnnexBStartCode(data: ByteArray, from: Int, length: Int = data.size): Pair<Int, Int>? {
        var i = from
        val end = length - 3
        while (i <= end) {
            if (data[i].toInt() == 0 && data[i + 1].toInt() == 0) {
                if (data[i + 2].toInt() == 1) {
                    return i to 3
                }
                if (i + 3 < length && data[i + 2].toInt() == 0 && data[i + 3].toInt() == 1) {
                    return i to 4
                }
            }
            i++
        }
        return null
    }

    private fun containsParameterSets(annexB: ByteArray, isHevc: Boolean, length: Int = annexB.size): Boolean {
        var hasVps = !isHevc
        var hasSps = false
        var hasPps = false
        var cursor = 0
        var scannedNals = 0
        while (cursor < length && scannedNals < 12) {
            val (startIdx, scLen) = findAnnexBStartCode(annexB, cursor, length) ?: break
            val hdrIdx = startIdx + scLen
            if (hdrIdx >= length) break
            if (isHevc) {
                val nalType = (annexB[hdrIdx].toInt() ushr 1) and 0x3f
                if (nalType == 32) hasVps = true
                if (nalType == 33) hasSps = true
                if (nalType == 34) hasPps = true
                if (nalType in 0..31) break
            } else {
                val nalType = annexB[hdrIdx].toInt() and 0x1f
                if (nalType == 7) hasSps = true
                if (nalType == 8) hasPps = true
                if (nalType == 1 || nalType == 5) break
            }
            if (hasVps && hasSps && hasPps) return true
            cursor = hdrIdx + 1
            scannedNals++
        }
        return hasVps && hasSps && hasPps
    }

    private fun extractLeadingParameterSets(annexB: ByteArray, isHevc: Boolean, length: Int = annexB.size): ByteArray? {
        var firstPsStart = -1
        var vclStart = -1
        var cursor = 0
        var scannedNals = 0
        while (cursor < length && scannedNals < 12) {
            val (startIdx, scLen) = findAnnexBStartCode(annexB, cursor, length) ?: break
            val hdrIdx = startIdx + scLen
            if (hdrIdx >= length) break
            val isPs: Boolean
            val isVcl: Boolean
            if (isHevc) {
                val nalType = (annexB[hdrIdx].toInt() ushr 1) and 0x3f
                isPs = nalType in 32..34
                isVcl = nalType in 0..31
            } else {
                val nalType = annexB[hdrIdx].toInt() and 0x1f
                isPs = nalType == 7 || nalType == 8
                isVcl = nalType == 1 || nalType == 5
            }
            if (isPs && firstPsStart < 0) {
                firstPsStart = startIdx
            }
            if (isVcl) {
                vclStart = startIdx
                break
            }
            cursor = hdrIdx + 1
            scannedNals++
        }
        if (firstPsStart >= 0 && vclStart > firstPsStart) {
            return annexB.copyOfRange(firstPsStart, vclStart)
        }
        return null
    }

    private fun capRgbaFallbackSize(width: Int, height: Int): Pair<Int, Int> {
        val rawW = width.coerceAtLeast(2)
        val rawH = height.coerceAtLeast(2)
        val longEdge = maxOf(rawW, rawH)
        val shortEdge = minOf(rawW, rawH)
        var scale = 1.0
        if (longEdge > RGBA_FALLBACK_MAX_LONG_EDGE) {
            scale = minOf(scale, RGBA_FALLBACK_MAX_LONG_EDGE.toDouble() / longEdge.toDouble())
        }
        if (shortEdge > RGBA_FALLBACK_MAX_SHORT_EDGE) {
            scale = minOf(scale, RGBA_FALLBACK_MAX_SHORT_EDGE.toDouble() / shortEdge.toDouble())
        }
        val cappedW = ((rawW * scale).roundToInt().coerceAtLeast(2)) and -2
        val cappedH = ((rawH * scale).roundToInt().coerceAtLeast(2)) and -2
        return cappedW.coerceAtLeast(2) to cappedH.coerceAtLeast(2)
    }

    private fun startImageReaderCapture(width: Int, height: Int): Surface {
        val (capW, capH) = capRgbaFallbackSize(width, height)
        currentWidth = capW
        currentHeight = capH
        val handler = captureHandler
        val reader = ImageReader.newInstance(capW, capH, PixelFormat.RGBA_8888, 2)
        reader.setOnImageAvailableListener({ r ->
            var image: Image? = null
            try {
                image = r.acquireLatestImage() ?: return@setOnImageAvailableListener
                extractLatestFrame(image, capW, capH)
            } catch (t: Throwable) {
                Log.w(TAG, "ImageReader frame failed: ${t.message}")
            } finally {
                runCatching { image?.close() }
            }
        }, handler)
        imageReader = reader
        return reader.surface
    }

    private fun releaseEncoderResources(
        prevCodec: MediaCodec?,
        prevSurface: Surface?,
        prevReader: ImageReader?,
        prevDrain: Thread?,
    ) {
        runCatching { prevCodec?.signalEndOfInputStream() }
        prevDrain?.interrupt()
        if (prevDrain != null && prevDrain !== Thread.currentThread()) {
            runCatching { prevDrain.join(250L) }
        }
        runCatching { prevCodec?.stop() }
        runCatching { prevCodec?.release() }
        runCatching { prevSurface?.release() }
        runCatching { prevReader?.close() }
    }

    private fun stopEncoderAndReaderOnly(notifyH264Inactive: Boolean = true) {
        encoderGeneration.incrementAndGet()
        activeEncoderSessionRunning?.set(false)
        activeEncoderSessionRunning = null
        runningEncoder.set(false)
        val prevDrain = encoderDrainThread
        encoderDrainThread = null
        val prevCodec = mediaCodec
        mediaCodec = null
        val prevSurface = codecInputSurface
        codecInputSurface = null
        val prevReader = imageReader
        imageReader = null
        releaseEncoderResources(prevCodec, prevSurface, prevReader, prevDrain)
        rgbaScratchBuffer = null
        rowScratchBuffer = null
        cachedSpsPps = null
        if (notifyH264Inactive) {
            h264Active.set(false)
            KukuNativeBridge.setH264Active(false)
        }
    }

    private fun stopAudioPlaybackCaptureOnly() {
        val rec: AudioRecord?
        val t: Thread?
        synchronized(audioStateLock) {
            audioActive.set(false)
            rec = audioRecord
            t = audioCaptureThread
            audioRecord = null
            audioCaptureThread = null
        }
        if (rec != null) {
            runCatching { rec.stop() }
        }
        t?.interrupt()
        if (t != null && t !== Thread.currentThread()) {
            runCatching { t.join(250L) }
        }
        if (rec != null && (t == null || !t.isAlive)) {
            if (audioReleasedFlags[rec]?.compareAndSet(false, true) != false) {
                runCatching { rec.release() }
            }
        }
        synchronized(audioLock) {
            audioQueue.clear()
        }
    }

    private fun stopCaptureInternal() {
        captureStopping.set(true)
        capturing.set(false)
        lastActiveSessionCount.set(0)
        explicitRemoteScreenLockActive = false
        releaseSessionScreenWakeLock()
        val prevScreenReceiver: BroadcastReceiver?
        val prevDisplayListener: DisplayManager.DisplayListener?
        val prevHandler: Handler?
        val prevThread: HandlerThread?
        val prevVd: VirtualDisplay?
        val prevProjection: MediaProjection?
        val prevCallback: MediaProjection.Callback?
        val prevCodec: MediaCodec?
        val prevSurface: Surface?
        val prevReader: ImageReader?
        val prevDrain: Thread?
        synchronized(captureLifecycleLock) {
            captureStartedAtMs = 0L
            lastObservedRotation = -1
            capturedContentState = null
            prevScreenReceiver = screenStateReceiver
            screenStateReceiver = null
            prevDisplayListener = displayListener
            displayListener = null
            prevHandler = captureHandler
            prevThread = captureThread
            captureHandler = null
            captureThread = null
            prevHandler?.removeCallbacksAndMessages(null)
            encoderGeneration.incrementAndGet()
            activeEncoderSessionRunning?.set(false)
            activeEncoderSessionRunning = null
            runningEncoder.set(false)
            prevDrain = encoderDrainThread
            encoderDrainThread = null
            prevCodec = mediaCodec
            mediaCodec = null
            prevSurface = codecInputSurface
            codecInputSurface = null
            prevReader = imageReader
            imageReader = null
            prevVd = virtualDisplay
            virtualDisplay = null
            prevProjection = projection
            prevCallback = mediaProjectionCallback
            projection = null
            mediaProjectionCallback = null
            rgbaScratchBuffer = null
            rowScratchBuffer = null
            cachedSpsPps = null
            h264Active.set(false)
            cachedLatestIdr = null
            synchronized(h264Lock) {
                h264Queue.clear()
            }
            if (activeService === this) {
                activeService = null
            }
        }
        KukuNativeBridge.setH264Active(false)
        val teardown = Runnable {
            runCatching { prevVd?.surface = null }
            releaseEncoderResources(prevCodec, prevSurface, prevReader, prevDrain)
            runCatching { prevVd?.release() }
            if (prevProjection != null && prevCallback != null) {
                runCatching { prevProjection.unregisterCallback(prevCallback) }
            }
            runCatching { prevProjection?.stop() }
        }
        if (prevHandler != null && prevThread != null && prevThread.isAlive && Thread.currentThread() !== prevThread) {
            val latch = CountDownLatch(1)
            val posted = prevHandler.post {
                try {
                    teardown.run()
                } finally {
                    prevThread.quitSafely()
                    latch.countDown()
                }
            }
            if (posted) {
                runCatching { latch.await(400L, TimeUnit.MILLISECONDS) }
            } else {
                teardown.run()
                prevThread.quitSafely()
            }
        } else {
            teardown.run()
            prevThread?.quitSafely()
        }
        if (!postToAudioCtrlIfAlive { stopAudioPlaybackCaptureOnly() }) {
            stopAudioPlaybackCaptureOnly()
        }
        prevScreenReceiver?.let { rec ->
            runCatching { unregisterReceiver(rec) }
        }
        prevDisplayListener?.let { listener ->
            runCatching {
                (getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager)
                    ?.unregisterDisplayListener(listener)
            }
        }
        LanMulticastLockManager.releaseForService(applicationContext, SERVICE_MULTICAST_KEY)
        pushNativeAgentStatus(false)
    }

    private fun requestSyncFrameInternal(wakeIfScreenOff: Boolean = false) {
        val handler = captureHandler ?: return
        if (Thread.currentThread() !== captureThread) {
            handler.post { requestSyncFrameInternal(wakeIfScreenOff) }
            return
        }
        val activeSessions = currentActiveSessionCount()
        val displayOn = isDisplayInteractiveAndOn()
        if (!displayOn) {
            if (!explicitRemoteScreenLockActive &&
                (activeSessions > 0 || wakeIfScreenOff) &&
                capturing.get() &&
                !captureStopping.get()
            ) {
                ensureSessionScreenAwake(
                    maxOf(activeSessions, 1),
                    forceWakeup = true,
                    holdSessionLock = activeSessions > 0,
                )
                schedulePostWakeEncoderRecovery(immediateSyncIfOn = false)
            }
            return
        }
        if (activeSessions > 0 && !explicitRemoteScreenLockActive) {
            ensureSessionScreenAwake(activeSessions, forceWakeup = false)
        }
        val codec = mediaCodec ?: return
        val activeGen = encoderGeneration.get()
        runCatching {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            }
            codec.setParameters(params)
        }
        val now = SystemClock.uptimeMillis()
        val lastEmit = lastVclEmittedAtMs.get()
        // On Android Surface-input MediaCodec, PARAMETER_KEY_REQUEST_SYNC_FRAME only marks the
        // NEXT incoming surface frame as IDR. When the phone screen is static for >=80ms,
        // VirtualDisplay stops repeating after 1 repeat and MediaCodec emits zero frames.
        // Nudging VirtualDisplay DPI by 1 (then restoring) on captureHandler forces SurfaceFlinger
        // to immediately composite 1 fresh frame onto codecInputSurface (<20ms), with a 35ms
        // cached SPS/PPS+IDR fallback if the physical display panel is suspended.
        if (capturing.get() && runningEncoder.get() && (lastEmit == 0L || now - lastEmit >= 80L)) {
            val prevNudge = lastStaticNudgeAtMs.get()
            if (now - prevNudge < 50L || !lastStaticNudgeAtMs.compareAndSet(prevNudge, now)) {
                return
            }
            val seqBefore = h264Sequence.get()
            val vd = virtualDisplay
            val w = currentWidth
            val h = currentHeight
            val dpi = currentDpi
            if (vd != null && w > 0 && h > 0) {
                val nudgeDpi = if (dpi < 640) dpi + 1 else dpi - 1
                runCatching { vd.resize(w, h, nudgeDpi) }
                handler.postDelayed({
                    if (capturing.get() &&
                        encoderGeneration.get() == activeGen &&
                        virtualDisplay === vd &&
                        currentWidth == w &&
                        currentHeight == h
                    ) {
                        runCatching { vd.resize(w, h, currentDpi) }
                    }
                }, 16L)
            }
            handler.postDelayed({
                if (!capturing.get() || !runningEncoder.get() || encoderGeneration.get() != activeGen) {
                    return@postDelayed
                }
                if (h264Sequence.get() == seqBefore) {
                    val cached = cachedLatestIdr
                    if (cached != null &&
                        cached.width == currentWidth &&
                        cached.height == currentHeight &&
                        cached.isHevc == preferHevc.get() &&
                        cached.annexB.isNotEmpty()
                    ) {
                        dispatchEncodedAccessUnit(
                            cached.width,
                            cached.height,
                            isKey = true,
                            isHevc = cached.isHevc,
                            payload = cached.annexB,
                        )
                    }
                }
            }, 35L)
        }
    }

    private fun updateBitrateInternal(bitrateBps: Int) {
        val clamped = bitrateBps.coerceIn(400_000, 50_000_000)
        if (kotlin.math.abs(clamped - targetBitrateBps.get()) < 24_000) return
        targetBitrateBps.set(clamped)
        val handler = captureHandler ?: return
        val apply = Runnable {
            val codec = mediaCodec ?: return@Runnable
            runCatching {
                val params = Bundle().apply {
                    putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, targetBitrateBps.get())
                }
                codec.setParameters(params)
            }
        }
        if (Thread.currentThread() !== captureThread) {
            handler.post(apply)
        } else {
            apply.run()
        }
    }

    @Volatile
    private var lastShapeReconfigMs = 0L

    private fun updateStreamShapeInternal(maxShortEdge: Int?, fps: Int?, useHevc: Boolean?) {
        var edgeChanged = false
        var startupUpgradeImmediate = false
        val now = SystemClock.uptimeMillis()
        if (maxShortEdge != null) {
            // `maxShortEdge <= 0` (`Original`) unlocks up to `1600` short-edge (`1600x2560` / `1440x3200` 2K+)
            val normEdge = if (maxShortEdge <= 0) 1600 else maxShortEdge.coerceIn(540, 1600)
            val prevEdge = targetMaxShortEdge.getAndSet(normEdge)
            if (prevEdge != normEdge) {
                edgeChanged = true
                val startedAt = captureStartedAtMs
                if (normEdge > prevEdge && startedAt > 0L && now - startedAt <= 400L) {
                    startupUpgradeImmediate = true
                }
            }
        }
        if (fps != null) {
            val normFps = fps.coerceIn(15, 120)
            val prevFps = targetFps.getAndSet(normFps)
            if (prevFps != normFps) {
                val handler = captureHandler
                val applyFps = Runnable {
                    val codec = mediaCodec ?: return@Runnable
                    val mime = if (preferHevc.get()) {
                        MediaFormat.MIMETYPE_VIDEO_HEVC
                    } else {
                        MediaFormat.MIMETYPE_VIDEO_AVC
                    }
                    val effFps = clampEncoderFpsForCodec(codec, mime, currentWidth, currentHeight, targetFps.get())
                    runCatching {
                        codec.setParameters(
                            Bundle().apply {
                                putInt(MediaFormat.KEY_OPERATING_RATE, effFps)
                            },
                        )
                    }
                }
                if (handler != null) {
                    if (Thread.currentThread() !== captureThread) {
                        handler.post(applyFps)
                    } else {
                        applyFps.run()
                    }
                }
            }
        }
        val hevcChanged = useHevc != null && preferHevc.getAndSet(useHevc) != useHevc
        if ((edgeChanged || hevcChanged) && capturing.get()) {
            val handler = captureHandler
            val sinceLast = if (lastShapeReconfigMs <= 0L) Long.MAX_VALUE else (now - lastShapeReconfigMs)
            if (hevcChanged || startupUpgradeImmediate || sinceLast >= 3000L) {
                handler?.removeCallbacks(deferredShapeReconfigRunnable)
                val (newW, newH, newDpi) = computeEvenCaptureBounds()
                if (newW != lastRequestedWidth || newH != lastRequestedHeight || hevcChanged) {
                    lastShapeReconfigMs = now
                    h264RuntimeStalled.set(false)
                    handler?.post {
                        reconfigureSurfaceImmediate(newW, newH, newDpi, shouldUseH264ForSession())
                    }
                }
            } else if (handler != null) {
                val delayMs = (3000L - sinceLast).coerceAtLeast(50L)
                handler.removeCallbacks(deferredShapeReconfigRunnable)
                handler.postDelayed(deferredShapeReconfigRunnable, delayMs)
            }
        }
    }

    private fun setCaptureModeInternal(useH264: Boolean) {
        val prev = preferH264.getAndSet(useH264)
        val wasStalled = if (useH264) h264RuntimeStalled.getAndSet(false) else false
        if (prev == useH264 && !wasStalled) return
        if (!capturing.get()) return
        val effective = useH264 && !h264RuntimeStalled.get()
        reconfigureSurfaceForSize(currentWidth, currentHeight, effective)
    }

    private fun extractLatestFrame(image: Image, width: Int, height: Int) {
        val plane = image.planes.firstOrNull() ?: return
        val buffer: ByteBuffer = plane.buffer
        val pixelStride = plane.pixelStride
        val rowStride = plane.rowStride
        val expectedRowBytes = width * pixelStride
        val requiredBytes = width * height * 4
        val rgba = rgbaScratchBuffer?.takeIf { it.size == requiredBytes }
            ?: ByteArray(requiredBytes).also { rgbaScratchBuffer = it }

        if (rowStride == expectedRowBytes && pixelStride == 4) {
            val copyLen = minOf(requiredBytes, buffer.remaining())
            buffer.get(rgba, 0, copyLen)
        } else {
            val rowScratch = rowScratchBuffer?.takeIf { it.size >= rowStride }
                ?: ByteArray(rowStride).also { rowScratchBuffer = it }
            for (row in 0 until height) {
                val copyLen = minOf(rowStride, buffer.remaining())
                buffer.get(rowScratch, 0, copyLen)
                System.arraycopy(rowScratch, 0, rgba, row * width * 4, minOf(width * 4, copyLen))
            }
        }

        if (SensitiveAppPrivacyShield.isShieldActive()) {
            return
        }
        if (KukuNativeBridge.onRgbaFrame(width, height, 0, rgba)) {
            latestWidth = width
            latestHeight = height
            frameSequence.incrementAndGet()
        } else {
            val copy = rgba.copyOf()
            synchronized(frameLock) {
                latestRgbaFrame = copy
                latestWidth = width
                latestHeight = height
                frameSequence.incrementAndGet()
            }
        }
    }

    private fun ensureNotificationChannel() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            CHANNEL_ID,
            "KuKu Remote Host Session",
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = "Active remote control session indicator"
            setShowBadge(false)
            setSound(null, null)
            enableVibration(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun postReauthRequiredNotification() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            REAUTH_CHANNEL_ID,
            "KuKu Remote Screen Capture Notice",
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            description = "Tap to restore Android screen capture authorization after lock"
            setShowBadge(true)
        }
        manager.createNotificationChannel(channel)
        val launchIntent = packageManager.getLaunchIntentForPackage(packageName)?.apply {
            addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP or
                    Intent.FLAG_ACTIVITY_CLEAR_TOP,
            )
            putExtra(EXTRA_REAUTH_CAPTURE, true)
        } ?: return
        val pending = PendingIntent.getActivity(
            this,
            903,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notice = Notification.Builder(this, REAUTH_CHANNEL_ID)
            .setContentTitle("KuKu 远程录屏授权已失效")
            .setContentText("锁屏后系统回收了屏幕录制权限，点击此处一键恢复被控待机")
            .setSmallIcon(android.R.drawable.ic_menu_view)
            .setAutoCancel(true)
            .setContentIntent(pending)
            .build()
        runCatching { manager.notify(REAUTH_NOTIFICATION_ID, notice) }
    }

    private fun cancelReauthRequiredNotification() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        runCatching { manager.cancel(REAUTH_NOTIFICATION_ID) }
    }

    private fun buildAntiSpyNotification(
        activeCount: Int,
        peerLabel: String?,
        activityLabel: String?,
    ): Notification {
        val stopIntent = Intent(this, KukuMediaProjectionService::class.java).apply {
            action = ACTION_STOP_CAPTURE
        }
        val stopPending = PendingIntent.getService(
            this,
            901,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val disconnectIntent = Intent(this, KukuMediaProjectionService::class.java).apply {
            action = ACTION_DISCONNECT_SESSIONS
        }
        val disconnectPending = PendingIntent.getService(
            this,
            902,
            disconnectIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val builder = if (activeCount > 0) {
            val peerText = peerLabel?.takeIf { it.isNotBlank() } ?: "同账号远端设备"
            val actText = activityLabel?.takeIf { it.isNotBlank() } ?: "正在实时观看屏幕"
            Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("正在被远程控制 · $peerText")
                .setContentText("$actText（点击下方按钮或连按两次音量下键立即断开）")
                .setSmallIcon(android.R.drawable.ic_menu_view)
                .setOngoing(true)
                .addAction(
                    Notification.Action.Builder(
                        null,
                        "断开本次连接",
                        disconnectPending,
                    ).build(),
                )
        } else {
            Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("KuKu 远程被控待命中")
                .setContentText("本机被控已开启，当前暂无设备连入")
                .setSmallIcon(android.R.drawable.ic_menu_view)
                .setOngoing(true)
        }
        return builder
            .setOnlyAlertOnce(true)
            .addAction(
                Notification.Action.Builder(
                    null,
                    "关闭被控",
                    stopPending,
                ).build(),
            )
            .build()
    }

    @Volatile
    private var lastNotifiedSig: String = ""

    private fun updateNoticeInternal(activeCount: Int, peerLabel: String, activityLabel: String) {
        val cleanCount = activeCount.coerceAtLeast(0)
        val prevCount = lastActiveSessionCount.getAndSet(cleanCount)
        val isNewSessionConnect = prevCount == 0 && cleanCount > 0
        if (cleanCount <= 0) {
            explicitRemoteScreenLockActive = false
            releaseSessionScreenWakeLock()
        } else if (isNewSessionConnect) {
            explicitRemoteScreenLockActive = false
        }
        if (!capturing.get() || captureStopping.get()) return
        if (cleanCount > 0) {
            if (!explicitRemoteScreenLockActive) {
                val wasScreenOff = !isDisplayInteractiveAndOn()
                ensureSessionScreenAwake(
                    cleanCount,
                    forceWakeup = isNewSessionConnect,
                )
                if (isNewSessionConnect && wasScreenOff) {
                    schedulePostWakeEncoderRecovery(immediateSyncIfOn = false)
                }
            }
            postToAudioCtrl { ensureAudioPlaybackCaptureStarted() }
        } else {
            // Release idle AudioRecord when 0 controllers are connected, while keeping
            // MediaProjection + VirtualDisplay alive so Android 14+ single-use token persists.
            if (audioCtrlHandler != null) {
                postToAudioCtrl { stopAudioPlaybackCaptureOnly() }
            }
        }
        val sig = "$cleanCount|${peerLabel.trim()}"
        if (sig == lastNotifiedSig) return
        lastNotifiedSig = sig
        val manager = getSystemService(NotificationManager::class.java) ?: return
        runCatching {
            manager.notify(
                NOTIFICATION_ID,
                buildAntiSpyNotification(cleanCount, peerLabel, activityLabel),
            )
        }
    }

    companion object {
        private const val TAG = "KukuMediaProjection"
        const val ACTION_START_CAPTURE = "com.kukuvm.remote.agent.START_CAPTURE"
        const val ACTION_START = ACTION_START_CAPTURE
        const val ACTION_STOP_CAPTURE = "com.kukuvm.remote.agent.STOP_CAPTURE"
        const val ACTION_DISCONNECT_SESSIONS = "com.kukuvm.remote.agent.DISCONNECT_SESSIONS"
        const val EXTRA_RESULT_CODE = "result_code"
        const val EXTRA_DATA_INTENT = "data_intent"
        const val EXTRA_RESULT_DATA = EXTRA_DATA_INTENT
        const val EXTRA_WIDTH = "width"
        const val EXTRA_HEIGHT = "height"
        const val EXTRA_DPI = "dpi"
        const val EXTRA_PEER_LABEL = "peer_label"
        const val EXTRA_REAUTH_CAPTURE = "reauth_capture"

        private const val CHANNEL_ID = "kuku_remote_host_session_silent"
        private const val REAUTH_CHANNEL_ID = "kuku_remote_capture_reauth"
        private const val NOTIFICATION_ID = 4401
        private const val REAUTH_NOTIFICATION_ID = 4402
        private const val SERVICE_MULTICAST_KEY = "media-projection"
        private const val RGBA_FALLBACK_MAX_SHORT_EDGE = 720
        private const val RGBA_FALLBACK_MAX_LONG_EDGE = 1280
        private const val WAKEUP_PULSE_TIMEOUT_MS = 5_000L
        private const val SESSION_SCREEN_WAKELOCK_TIMEOUT_MS = 15 * 60_000L

        @Volatile
        private var activeService: KukuMediaProjectionService? = null

        @Volatile
        private var explicitRemoteScreenLockActive = false

        private val capturing = AtomicBoolean(false)
        private val preferH264 = AtomicBoolean(true)
        private val preferHevc = AtomicBoolean(false)
        private val h264Active = AtomicBoolean(false)
        private val audioActive = AtomicBoolean(false)
        private val targetBitrateBps = AtomicInteger(12_000_000)
        private val targetMaxShortEdge = AtomicInteger(1080)
        private val targetFps = AtomicInteger(60)

        private val frameLock = Any()
        private val frameSequence = AtomicLong(0L)

        private val h264Lock = Any()
        private val h264Sequence = AtomicLong(0L)
        private val h264Queue = ArrayDeque<EncodedAndroidH264Frame>(64)

        private val audioLock = Any()
        private val audioQueue = ArrayDeque<ByteArray>(24)

        private fun enqueueAudioPcm24k(pcm1920: ByteArray) {
            synchronized(audioLock) {
                while (audioQueue.size >= 20) {
                    audioQueue.removeFirst()
                }
                audioQueue.addLast(pcm1920)
            }
        }

        fun drainAudioPcm24k(maxChunks: Int = 6): List<ByteArray> = synchronized(audioLock) {
            if (audioQueue.isEmpty()) return emptyList()
            val out = ArrayList<ByteArray>(minOf(maxChunks, audioQueue.size))
            while (out.size < maxChunks && audioQueue.isNotEmpty()) {
                out.add(audioQueue.removeFirst())
            }
            out
        }

        @Volatile
        private var latestRgbaFrame: ByteArray? = null

        @Volatile
        private var cachedLatestIdr: EncodedAndroidH264Frame? = null

        @Volatile
        private var latestWidth: Int = 0

        @Volatile
        private var latestHeight: Int = 0

        private data class CapturedContentState(val width: Int, val height: Int, val rotation: Int)

        @Volatile
        private var capturedContentState: CapturedContentState? = null

        fun isCapturing(): Boolean = capturing.get()

        fun isH264Active(): Boolean = h264Active.get()

        fun isAudioCaptureActive(): Boolean = audioActive.get()

        fun ensureAudioCapture() {
            val svc = activeService ?: return
            svc.postToAudioCtrl { svc.ensureAudioPlaybackCaptureStarted() }
        }

        fun latestFrameSeq(): Long = frameSequence.get()

        fun latestH264Seq(): Long = h264Sequence.get()

        fun queryMaxDisplayRefreshHz(context: Context): Int {
            val dm = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
            val disp = dm?.getDisplay(Display.DEFAULT_DISPLAY)
            if (disp != null) {
                val maxModeHz = runCatching {
                    disp.supportedModes.maxOfOrNull { it.refreshRate.roundToInt() }
                }.getOrNull()
                if (maxModeHz != null && maxModeHz >= 30) {
                    return maxModeHz.coerceIn(30, 120)
                }
                val curHz = runCatching { disp.refreshRate.roundToInt() }.getOrDefault(60)
                if (curHz >= 30) {
                    return curHz.coerceIn(30, 120)
                }
            }
            return 60
        }

        fun computeCaptureBoundsForContext(
            context: Context,
            shortEdgeOverride: Int? = null,
        ): Triple<Int, Int, Int> {
            var rawW = 0
            var rawH = 0
            var rawDpi = 0
            val capSnapshot = capturedContentState
            val capWOverride = capSnapshot?.width ?: 0
            val capHOverride = capSnapshot?.height ?: 0
            val capRotOverride = capSnapshot?.rotation ?: -1
            val dmService = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
            val disp = dmService?.getDisplay(Display.DEFAULT_DISPLAY)
            if (disp != null) {
                val realMetrics = DisplayMetrics()
                @Suppress("DEPRECATION")
                runCatching { disp.getRealMetrics(realMetrics) }
                if (realMetrics.densityDpi > 0) {
                    rawDpi = realMetrics.densityDpi
                }
                val rot = runCatching { disp.rotation }.getOrDefault(Surface.ROTATION_0)
                val useCapOverride = capWOverride > 0 && capHOverride > 0 &&
                    (capRotOverride == -1 || capRotOverride == rot)
                if (useCapOverride) {
                    rawW = capWOverride
                    rawH = capHOverride
                } else {
                    val swapped = rot == Surface.ROTATION_90 || rot == Surface.ROTATION_270
                    val mode = runCatching { disp.mode }.getOrNull()
                    val expW = if (mode != null && mode.physicalWidth > 0 && mode.physicalHeight > 0) {
                        if (swapped) mode.physicalHeight else mode.physicalWidth
                    } else 0
                    val expH = if (mode != null && mode.physicalWidth > 0 && mode.physicalHeight > 0) {
                        if (swapped) mode.physicalWidth else mode.physicalHeight
                    } else 0

                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        val displayCtx = runCatching { context.createDisplayContext(disp) }.getOrNull() ?: context
                        val wm = (displayCtx.getSystemService(Context.WINDOW_SERVICE) as? WindowManager)
                            ?: (context.getSystemService(Context.WINDOW_SERVICE) as? WindowManager)
                        val bounds = wm?.let { runCatching { it.maximumWindowMetrics.bounds }.getOrNull() }
                        if (bounds != null && bounds.width() > 0 && bounds.height() > 0) {
                            rawW = bounds.width()
                            rawH = bounds.height()
                        }
                    }
                    if (rawW <= 0 || rawH <= 0) {
                        if (realMetrics.widthPixels > 0 && realMetrics.heightPixels > 0) {
                            rawW = realMetrics.widthPixels
                            rawH = realMetrics.heightPixels
                        }
                    }
                    if (expW > 0 && expH > 0) {
                        if (rawW <= 0 || rawH <= 0) {
                            rawW = expW
                            rawH = expH
                        } else {
                            val expLandscape = expW > expH
                            val expPortrait = expH > expW
                            val rawLandscape = rawW > rawH
                            val rawPortrait = rawH > rawW
                            if ((expLandscape && rawPortrait) || (expPortrait && rawLandscape)) {
                                val tmp = rawW
                                rawW = rawH
                                rawH = tmp
                            }
                        }
                    }
                }
            } else if (capWOverride > 0 && capHOverride > 0) {
                rawW = capWOverride
                rawH = capHOverride
            }
            val fallbackDm = context.resources.displayMetrics
            if (rawW <= 0 || rawH <= 0) {
                rawW = fallbackDm.widthPixels
                rawH = fallbackDm.heightPixels
            }
            if (rawDpi <= 0) {
                rawDpi = fallbackDm.densityDpi
            }
            rawW = rawW.coerceAtLeast(360)
            rawH = rawH.coerceAtLeast(360)
            val cleanDpi = rawDpi.coerceIn(120, 640)

            val shortLimit = (shortEdgeOverride ?: targetMaxShortEdge.get()).let {
                if (it <= 0) 1600 else it.coerceIn(540, 1600)
            }
            val maxLongCap = when {
                shortLimit >= 1440 -> 3200
                shortLimit >= 1080 -> 2400
                else -> 1600
            }
            val longEdge = max(rawW, rawH)
            var scale = if (longEdge > maxLongCap) maxLongCap.toDouble() / longEdge else 1.0
            val curShort = minOf(rawW, rawH) * scale
            if (curShort > shortLimit) {
                scale *= shortLimit.toDouble() / curShort
            }
            val capW = ((rawW * scale).roundToInt().coerceAtLeast(360)) and -2
            val capH = ((rawH * scale).roundToInt().coerceAtLeast(360)) and -2
            return Triple(capW, capH, cleanDpi)
        }

        private fun enqueueH264Frame(
            width: Int,
            height: Int,
            keyframe: Boolean,
            isHevc: Boolean,
            payload: ByteArray,
        ) {
            val seq = h264Sequence.incrementAndGet()
            val unit = EncodedAndroidH264Frame(
                seq = seq,
                width = width,
                height = height,
                keyframe = keyframe,
                isHevc = isHevc,
                annexB = payload,
            )
            var requestFreshIdr = false
            synchronized(h264Lock) {
                if (keyframe) {
                    h264Queue.clear()
                    h264Queue.addLast(unit)
                } else {
                    val fmtMismatch = h264Queue.firstOrNull()?.let { first ->
                        first.width != width || first.height != height || first.isHevc != isHevc
                    } ?: false
                    if (fmtMismatch) {
                        h264Queue.clear()
                        requestFreshIdr = true
                    } else if (h264Queue.isEmpty()) {
                        requestFreshIdr = true
                    } else {
                        if (h264Queue.size == 54 || h264Queue.size >= 64) {
                            requestFreshIdr = true
                        }
                        if (h264Queue.size < 96) {
                            h264Queue.addLast(unit)
                        }
                    }
                }
                latestWidth = width
                latestHeight = height
            }
            if (requestFreshIdr) {
                activeService?.requestSyncFrameInternal(wakeIfScreenOff = false)
            }
        }

        fun popNextH264Frame(sinceSeq: Long): EncodedAndroidH264Frame? {
            var shouldRequestIdr = false
            val selected = synchronized(h264Lock) {
                if (sinceSeq <= 0L) {
                    val anchor = h264Queue.lastOrNull { it.keyframe } ?: cachedLatestIdr
                    if (anchor == null || (h264Queue.isNotEmpty() && h264Queue.last().seq > anchor.seq)) {
                        shouldRequestIdr = true
                    }
                    anchor
                } else {
                    if (h264Queue.isEmpty()) {
                        null
                    } else {
                        // Instant catch-up: jump directly to newest IDR keyframe if a newer GOP arrived while congested
                        h264Queue.lastOrNull { it.seq > sinceSeq && it.keyframe }
                            ?: h264Queue.firstOrNull { it.seq > sinceSeq }
                    }
                }
            }
            if (shouldRequestIdr) {
                requestSyncFrame()
            }
            return selected
        }

        @JvmStatic
        fun onExplicitRemoteLockScreen() {
            explicitRemoteScreenLockActive = true
            activeService?.let { svc ->
                val handler = svc.captureHandler
                handler?.removeCallbacks(svc.postWakeSyncNudgeRunnable)
                handler?.removeCallbacks(svc.postWakeRecoverRunnable)
                svc.releaseSessionScreenWakeLock()
            }
        }

        @JvmStatic
        fun clearExplicitRemoteLockScreen() {
            explicitRemoteScreenLockActive = false
        }

        @JvmStatic
        fun onExplicitRemoteWakeScreen() {
            explicitRemoteScreenLockActive = false
            activeService?.let { svc ->
                if (!capturing.get() || svc.captureStopping.get()) return@let
                val activeSessions = svc.currentActiveSessionCount()
                val wasScreenOff = !svc.isDisplayInteractiveAndOn()
                if (activeSessions > 0 || wasScreenOff) {
                    svc.ensureSessionScreenAwake(
                        maxOf(activeSessions, 1),
                        forceWakeup = true,
                        holdSessionLock = activeSessions > 0,
                    )
                    if (wasScreenOff) {
                        svc.schedulePostWakeEncoderRecovery(immediateSyncIfOn = false)
                    }
                }
            }
        }

        fun requestSyncFrame() {
            activeService?.requestSyncFrameInternal(wakeIfScreenOff = true)
        }

        fun setBitrate(bitrateBps: Int) {
            activeService?.updateBitrateInternal(bitrateBps)
                ?: targetBitrateBps.set(bitrateBps.coerceIn(400_000, 50_000_000))
        }

        fun setStreamShape(maxShortEdge: Int?, fps: Int?, useHevc: Boolean?) {
            val svc = activeService
            if (svc != null) {
                svc.updateStreamShapeInternal(maxShortEdge, fps, useHevc)
            } else {
                if (maxShortEdge != null) {
                    targetMaxShortEdge.set(if (maxShortEdge <= 0) 1600 else maxShortEdge.coerceIn(540, 1600))
                }
                if (fps != null) {
                    targetFps.set(fps.coerceIn(15, 120))
                }
                if (useHevc != null) {
                    preferHevc.set(useHevc)
                }
            }
        }

        fun setCaptureMode(useH264: Boolean) {
            activeService?.setCaptureModeInternal(useH264) ?: preferH264.set(useH264)
        }

        fun updateLiveSessionNotice(activeCount: Int, peerLabel: String, activityLabel: String) {
            activeService?.updateNoticeInternal(activeCount, peerLabel, activityLabel)
        }

        fun snapshotLatestFrame(): Triple<ByteArray, Int, Int>? = synchronized(frameLock) {
            val bytes = latestRgbaFrame ?: return null
            Triple(bytes.copyOf(), latestWidth, latestHeight)
        }

        fun requestStop(context: Context) {
            runCatching {
                context.startService(
                    Intent(context, KukuMediaProjectionService::class.java).apply {
                        action = ACTION_STOP_CAPTURE
                    },
                )
            }
        }
    }
}
