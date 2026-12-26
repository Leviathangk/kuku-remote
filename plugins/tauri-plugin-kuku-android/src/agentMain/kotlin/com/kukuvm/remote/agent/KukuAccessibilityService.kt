package com.kukuvm.remote.agent

import android.accessibilityservice.AccessibilityService
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.hardware.display.DisplayManager
import android.media.AudioManager
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.text.TextUtils
import android.util.DisplayMetrics
import android.util.TypedValue
import android.view.Display
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs

/**
 * Agent-side Accessibility host for zero-ADB multitouch injection, system-wide active remote
 * control floating guard pill (`TYPE_ACCESSIBILITY_OVERLAY`), and anti-spy hardware kill switch.
 *
 * Security guarantees:
 * - Only runs in `agent` and `full` flavors; absent from App Store `controller` builds.
 * - Whenever ≥1 remote controller is connected (`activeRemoteSessions > 0`), displays an
 *   unmistakable floating security capsule across all apps showing who is controlling the phone,
 *   live behavior status, and a 1-tap Disconnect button (no `SYSTEM_ALERT_WINDOW` permission needed).
 * - Double-pressing **Volume Down** within 500ms immediately terminates every active remote
 *   session, releases all virtual pointer slots, disables AMOLED privacy blackout, and alerts
 *   the foreground notification / Rust KRP host bridge.
 */
class KukuAccessibilityService : AccessibilityService() {

    private var synthesizer: AccessibilitySlotSynthesizer? = null
    private val lastVolumeDownMs = AtomicLong(0L)
    private val mainHandler = Handler(Looper.getMainLooper())
    private var blackoutView: View? = null
    private var blackoutHintView: TextView? = null
    private var guardOverlayView: View? = null
    private var guardOverlayMode: String = ""
    private var guardTitleView: TextView? = null
    private var guardSubView: TextView? = null
    private var guardApproveBtn: TextView? = null
    private var guardRejectBtn: TextView? = null
    private var guardMiniDotView: View? = null
    private var guardLayoutParams: WindowManager.LayoutParams? = null
    private var lastExpandedX: Int? = null
    private var lastExpandedY: Int? = null
    private var lastMiniX: Int? = null
    private var lastMiniY: Int? = null
    private var safetyNoticeView: View? = null
    private var safetyNoticeTitleView: TextView? = null
    private var safetyNoticeBodyView: TextView? = null
    private var safetyNoticeShowingDontRemind: Boolean = false
    private val approvalExpiryRunnable = Runnable { refreshOverlaysOnMain() }

    private fun pushNativeA11yStatus(a11yGrantedNow: Boolean) {
        val pm = getSystemService(POWER_SERVICE) as? PowerManager
        val bm = getSystemService(BATTERY_SERVICE) as? BatteryManager
        val batteryPct = bm?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
            ?.takeIf { it in 0..100 } ?: -1
        val maxHz = KukuMediaProjectionService.queryMaxDisplayRefreshHz(this)
        KukuNativeBridge.onAgentStatus(
            capturing = KukuMediaProjectionService.isCapturing(),
            a11yGranted = a11yGrantedNow,
            screenOff = pm?.isInteractive == false,
            batteryPercent = batteryPct,
            charging = bm?.isCharging == true,
            maxRefreshHz = maxHz,
        )
    }

    @Volatile
    private var cachedDisplayW: Int = 0
    @Volatile
    private var cachedDisplayH: Int = 0
    private val cachedDisplayAtMs = AtomicLong(0L)
    private var displayListenerRegistered: Boolean = false
    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) {
            if (displayId == Display.DEFAULT_DISPLAY) invalidateDisplaySizeCache()
        }

        override fun onDisplayRemoved(displayId: Int) {
            if (displayId == Display.DEFAULT_DISPLAY) invalidateDisplaySizeCache()
        }

        override fun onDisplayChanged(displayId: Int) {
            if (displayId == Display.DEFAULT_DISPLAY) invalidateDisplaySizeCache()
        }
    }

    private fun invalidateDisplaySizeCache() {
        cachedDisplayAtMs.set(0L)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        invalidateDisplaySizeCache()
    }

    override fun onServiceConnected() {
        super.onServiceConnected()
        synthesizer = AccessibilitySlotSynthesizer(this)
        instance = this
        serviceConnected.set(true)
        if (!displayListenerRegistered) {
            val dm = getSystemService(DISPLAY_SERVICE) as? DisplayManager
            if (dm != null) {
                runCatching {
                    dm.registerDisplayListener(displayListener, Handler(Looper.getMainLooper()))
                    displayListenerRegistered = true
                }
            }
        }
        invalidateDisplaySizeCache()
        pushNativeA11yStatus(true)
        if (activeRemoteSessions.get() > 0 ||
            hasActivePendingApproval() ||
            shouldShowStandbyMiniOverlay()
        ) {
            refreshOverlaysOnMain()
        }
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // Metadata package/class inspection only on window transitions; KuKu never scrapes UI hierarchies or passwords.
        if (event?.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) {
            val changed = SensitiveAppPrivacyShield.onForegroundWindowChanged(
                event.packageName?.toString(),
                event.className?.toString(),
            )
            if (SensitiveAppPrivacyShield.isShieldActive() && activeRemoteSessions.get() > 0) {
                synthesizer?.releaseAllPointers()
            }
            if (changed) {
                val screenInteractive =
                    (getSystemService(POWER_SERVICE) as? PowerManager)?.isInteractive != false
                if (!SensitiveAppPrivacyShield.isShieldActive() &&
                    activeRemoteSessions.get() > 0 &&
                    screenInteractive
                ) {
                    KukuMediaProjectionService.requestSyncFrame()
                }
                refreshOverlaysOnMain()
            }
        }
    }

    override fun onInterrupt() {
        synthesizer?.releaseAllPointers()
    }

    override fun onKeyEvent(event: KeyEvent?): Boolean {
        if (event != null &&
            event.action == KeyEvent.ACTION_DOWN &&
            event.keyCode == KeyEvent.KEYCODE_VOLUME_DOWN &&
            event.repeatCount == 0 &&
            activeRemoteSessions.get() > 0
        ) {
            val now = SystemClock.elapsedRealtime()
            val prev = lastVolumeDownMs.getAndSet(now)
            if (prev > 0L && (now - prev) <= DOUBLE_PRESS_WINDOW_MS) {
                lastVolumeDownMs.set(0L)
                triggerEmergencyDisconnect("hardware_volume_down_double_press")
                return true
            }
        }
        if (com.kukuvm.remote.KukuHardwareInputBridge.onAccessibilityKeyEvent(event)) {
            return true
        }
        return super.onKeyEvent(event)
    }

    override fun onDestroy() {
        if (displayListenerRegistered) {
            val dm = getSystemService(DISPLAY_SERVICE) as? DisplayManager
            runCatching { dm?.unregisterDisplayListener(displayListener) }
            displayListenerRegistered = false
        }
        invalidateDisplaySizeCache()
        hideSafetyNoticeOverlayImmediate()
        SensitiveAppPrivacyShield.reset()
        hideGuardOverlay()
        hideBlackoutOverlay()
        synthesizer?.destroy()
        synthesizer = null
        serviceConnected.set(false)
        if (instance === this) {
            instance = null
        }
        pushNativeA11yStatus(false)
        super.onDestroy()
    }

    private fun dp(value: Float): Int =
        TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value,
            resources.displayMetrics,
        ).toInt()

    private fun realDisplaySize(): Pair<Int, Int> {
        val now = SystemClock.elapsedRealtime()
        val cachedAt = cachedDisplayAtMs.get()
        val cw = cachedDisplayW
        val ch = cachedDisplayH
        if (cw > 0 && ch > 0 && cachedAt > 0L && (now - cachedAt) < 1_000L) {
            return cw to ch
        }
        val (w, h) = queryRealDisplaySize()
        cachedDisplayW = w
        cachedDisplayH = h
        cachedDisplayAtMs.set(now)
        return w to h
    }

    private fun queryRealDisplaySize(): Pair<Int, Int> {
        val dmService = getSystemService(DISPLAY_SERVICE) as? DisplayManager
        val disp = dmService?.getDisplay(Display.DEFAULT_DISPLAY)
        if (disp != null) {
            val rot = runCatching { disp.rotation }.getOrDefault(Surface.ROTATION_0)
            val swapped = rot == Surface.ROTATION_90 || rot == Surface.ROTATION_270
            val mode = runCatching { disp.mode }.getOrNull()
            val expW = if (mode != null && mode.physicalWidth > 0 && mode.physicalHeight > 0) {
                if (swapped) mode.physicalHeight else mode.physicalWidth
            } else 0
            val expH = if (mode != null && mode.physicalWidth > 0 && mode.physicalHeight > 0) {
                if (swapped) mode.physicalWidth else mode.physicalHeight
            } else 0

            var rawW = 0
            var rawH = 0
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val displayCtx = runCatching { createDisplayContext(disp) }.getOrNull() ?: this
                val displayWm = displayCtx.getSystemService(WINDOW_SERVICE) as? WindowManager
                val bounds = displayWm?.let { runCatching { it.maximumWindowMetrics.bounds }.getOrNull() }
                if (bounds != null && bounds.width() > 0 && bounds.height() > 0) {
                    rawW = bounds.width()
                    rawH = bounds.height()
                }
            }
            if (rawW <= 0 || rawH <= 0) {
                val realMetrics = DisplayMetrics()
                @Suppress("DEPRECATION")
                runCatching { disp.getRealMetrics(realMetrics) }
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
            if (rawW > 0 && rawH > 0) {
                return rawW.coerceAtLeast(360) to rawH.coerceAtLeast(360)
            }
        }
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager
        if (wm != null) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val bounds = runCatching { wm.maximumWindowMetrics.bounds }.getOrNull()
                if (bounds != null && bounds.width() > 0 && bounds.height() > 0) {
                    return bounds.width().coerceAtLeast(360) to bounds.height().coerceAtLeast(360)
                }
            }
            val dm = DisplayMetrics()
            @Suppress("DEPRECATION")
            wm.defaultDisplay?.getRealMetrics(dm)
            if (dm.widthPixels > 0 && dm.heightPixels > 0) {
                return dm.widthPixels to dm.heightPixels
            }
        }
        val fallback = resources.displayMetrics
        return fallback.widthPixels.coerceAtLeast(360) to fallback.heightPixels.coerceAtLeast(360)
    }

    fun dispatchNormalizedTouch(
        pointerId: Int,
        phase: PointerPhase,
        normX: Float,
        normY: Float,
    ): Boolean {
        if (SensitiveAppPrivacyShield.isShieldActive()) {
            synthesizer?.releaseAllPointers()
            return false
        }
        val synth = synthesizer ?: return false
        val (dispW, dispH) = realDisplaySize()
        val xPx = normX.coerceIn(0f, 1f) * dispW
        val yPx = normY.coerceIn(0f, 1f) * dispH
        return synth.dispatchPointer(
            pointerId = pointerId,
            phase = phase,
            xPx = xPx,
            yPx = yPx,
            displayWidthPx = dispW,
            displayHeightPx = dispH,
        )
    }

    fun dispatchNormalizedWheelScroll(
        anchorNormX: Float,
        anchorNormY: Float,
        deltaNormX: Float,
        deltaNormY: Float,
    ): Boolean {
        if (SensitiveAppPrivacyShield.isShieldActive()) {
            return false
        }
        val synth = synthesizer ?: return false
        val (dispW, dispH) = realDisplaySize()
        val ax = anchorNormX.coerceIn(0.10f, 0.90f) * dispW
        val ay = anchorNormY.coerceIn(0.12f, 0.88f) * dispH
        val dx = deltaNormX.coerceIn(-0.60f, 0.60f) * dispW
        val dy = deltaNormY.coerceIn(-0.60f, 0.60f) * dispH
        return synth.dispatchScroll(
            anchorXPx = ax,
            anchorYPx = ay,
            deltaXPx = dx,
            deltaYPx = dy,
            displayWidthPx = dispW,
            displayHeightPx = dispH,
        )
    }

    fun lockScreen(): Boolean = performNav(GlobalNavAction.LOCK_SCREEN)

    fun performNav(action: GlobalNavAction): Boolean {
        if (SensitiveAppPrivacyShield.isShieldActive()) {
            return false
        }
        val synth = synthesizer ?: return false
        if (action == GlobalNavAction.LOCK_SCREEN) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
                return false
            }
            KukuMediaProjectionService.onExplicitRemoteLockScreen()
        }
        val ok = synth.performGlobalNav(action)
        if (!ok && action == GlobalNavAction.LOCK_SCREEN) {
            KukuMediaProjectionService.clearExplicitRemoteLockScreen()
        }
        return ok
    }

    fun adjustSystemVolume(direction: Int): Boolean {
        val am = getSystemService(AUDIO_SERVICE) as? AudioManager ?: return false
        val dir = if (direction >= 0) AudioManager.ADJUST_RAISE else AudioManager.ADJUST_LOWER
        return runCatching {
            am.adjustVolume(dir, AudioManager.FLAG_SHOW_UI)
            true
        }.getOrDefault(false)
    }

    fun wakeDeviceScreen(): Boolean {
        val pm = getSystemService(POWER_SERVICE) as? PowerManager ?: return false
        return runCatching {
            KukuMediaProjectionService.onExplicitRemoteWakeScreen()
            @Suppress("DEPRECATION")
            val wl = pm.newWakeLock(
                PowerManager.SCREEN_BRIGHT_WAKE_LOCK or PowerManager.ACQUIRE_CAUSES_WAKEUP,
                "kuku:remote_a11y_wake",
            ).apply {
                setReferenceCounted(false)
            }
            wl.acquire(3_000L)
            true
        }.getOrDefault(false)
    }

    fun setBlackoutOverlayEnabled(enabled: Boolean): Boolean {
        // Android MediaProjection captures the composited display including Accessibility overlays,
        // so attaching an opaque blackout View blanks out the remote video stream too.
        setBlackoutState(false)
        refreshOverlaysOnMain()
        return !enabled
    }

    private fun refreshOverlaysOnMain() {
        mainHandler.post {
            mainHandler.removeCallbacks(approvalExpiryRunnable)
            val nowMs = System.currentTimeMillis()
            val pendingReqId = pendingApprovalRequestId
            val pendingExp = pendingApprovalExpiresAtMs
            val hasPending = pendingReqId.isNotBlank() && pendingExp > nowMs
            val count = activeRemoteSessions.get()
            val peer = latestControllerName.ifBlank { "远端设备" }
            val act = latestActivityLabel.ifBlank { "正在实时观看屏幕" }

            if (hasPending) {
                hideBlackoutOverlayImmediate()
                showOrUpdateApprovalOverlayImmediate(
                    requestId = pendingReqId,
                    clientName = pendingApprovalClientName.ifBlank { "远端主控设备" },
                    clientPlatform = pendingApprovalClientPlatform.ifBlank { "remote" },
                )
                val delayMs = (pendingExp - nowMs + 60L).coerceIn(100L, 32_000L)
                mainHandler.postDelayed(approvalExpiryRunnable, delayMs)
                return@post
            }

            if (count <= 0) {
                hideSafetyNoticeOverlayImmediate()
                hideBlackoutOverlayImmediate()
                if (shouldShowStandbyMiniOverlay()) {
                    showOrUpdateMiniGuardOverlayImmediate(activeCount = 0, standbyOnly = true)
                } else {
                    hideGuardOverlayImmediate()
                }
                return@post
            }

            if (safetyNoticeBody.isNotBlank() || safetyNoticeTitle.isNotBlank()) {
                showOrUpdateSafetyNoticeOverlayImmediate()
            } else {
                hideSafetyNoticeOverlayImmediate()
            }

            if (blackoutEnabled.get()) {
                hideGuardOverlayImmediate()
                showOrUpdateBlackoutOverlayImmediate(peer, act)
            } else if (SensitiveAppPrivacyShield.isShieldActive()) {
                hideBlackoutOverlayImmediate()
                showOrUpdateGuardOverlayImmediate(
                    count,
                    "隐私保护中 · 敏感界面已遮蔽",
                    "${SensitiveAppPrivacyShield.currentLabel()}画面与远程操控已自动暂停",
                )
            } else {
                hideBlackoutOverlayImmediate()
                val showMini = when (overlayMode) {
                    "collapsed", "keep_alive_mini" -> !userExpandedDuringSession.get()
                    else -> userCollapsedDuringSession.get()
                }
                if (showMini) {
                    showOrUpdateMiniGuardOverlayImmediate(activeCount = count, standbyOnly = false)
                } else {
                    showOrUpdateGuardOverlayImmediate(count, peer, act)
                }
            }
        }
    }

    private fun showOrUpdateApprovalOverlayImmediate(
        requestId: String,
        clientName: String,
        clientPlatform: String,
    ) {
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        val titleStr = "请求远程控制本机 · $clientName"
        val subStr = "${clientPlatform.uppercase()} · 请确认是否允许远控连接"

        if (guardOverlayView != null && guardOverlayMode == "approval") {
            guardTitleView?.text = titleStr
            guardSubView?.text = subStr
            guardApproveBtn?.setOnClickListener {
                submitApprovalDecision(requestId, true)
            }
            guardRejectBtn?.setOnClickListener {
                submitApprovalDecision(requestId, false)
            }
            return
        }
        if (guardOverlayView != null) {
            hideGuardOverlayImmediate()
        }

        val pillBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#F00F172A"))
            setStroke(dp(1f).coerceAtLeast(1), Color.parseColor("#CCF59E0B"))
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = pillBg
            setPadding(dp(12f), dp(8f), dp(8f), dp(8f))
            elevation = dp(10f).toFloat()
        }

        val dotBg = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(Color.parseColor("#F59E0B"))
        }
        val dot = View(this).apply {
            background = dotBg
        }
        root.addView(
            dot,
            LinearLayout.LayoutParams(dp(8f), dp(8f)).apply {
                rightMargin = dp(8f)
            },
        )

        val textCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val titleTv = TextView(this).apply {
            text = titleStr
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTypeface(typeface, Typeface.BOLD)
            maxLines = 1
        }
        val subTv = TextView(this).apply {
            text = subStr
            setTextColor(Color.parseColor("#FDE68A"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10.5f)
            maxLines = 1
        }
        textCol.addView(titleTv)
        textCol.addView(subTv)
        root.addView(
            textCol,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                rightMargin = dp(10f)
            },
        )

        val approveBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#10B981"))
        }
        val approveBtn = TextView(this).apply {
            text = "同意"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            setTypeface(typeface, Typeface.BOLD)
            background = approveBg
            setPadding(dp(11f), dp(5f), dp(11f), dp(5f))
            setOnClickListener {
                submitApprovalDecision(requestId, true)
            }
        }
        root.addView(
            approveBtn,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                rightMargin = dp(6f)
            },
        )

        val rejectBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#DC2626"))
        }
        val rejectBtn = TextView(this).apply {
            text = "拒绝"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            setTypeface(typeface, Typeface.BOLD)
            background = rejectBg
            setPadding(dp(11f), dp(5f), dp(11f), dp(5f))
            setOnClickListener {
                submitApprovalDecision(requestId, false)
            }
        }
        root.addView(rejectBtn)

        val params = WindowManager.LayoutParams(
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
            x = 0
            y = dp(42f)
        }

        runCatching {
            wm.addView(root, params)
            guardOverlayView = root
            guardOverlayMode = "approval"
            guardTitleView = titleTv
            guardSubView = subTv
            guardApproveBtn = approveBtn
            guardRejectBtn = rejectBtn
            guardLayoutParams = params
        }
    }

    private fun guardWindowFlags(): Int =
        WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
            WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN

    private fun showOrUpdateGuardOverlayImmediate(count: Int, peerName: String, activityText: String) {
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        val desiredFlags = guardWindowFlags()
        val isPrivacyShieldTitle = peerName.startsWith("隐私保护中")
        val titleStr = if (isPrivacyShieldTitle) {
            peerName
        } else if (count > 1) {
            "正在被远控 ($count 台) · $peerName"
        } else {
            "正在被远控 · $peerName"
        }

        val existing = guardOverlayView
        if (existing != null && guardOverlayMode == "active") {
            guardTitleView?.text = titleStr
            guardSubView?.text = activityText
            val lp = guardLayoutParams
            if (lp != null && lp.flags != desiredFlags) {
                lp.flags = desiredFlags
                runCatching { wm.updateViewLayout(existing, lp) }
            }
            return
        }
        if (existing != null) {
            hideGuardOverlayImmediate()
        }

        val pillBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#EB0F172A"))
            setStroke(dp(1f).coerceAtLeast(1), Color.parseColor("#8810B981"))
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = pillBg
            setPadding(dp(12f), dp(7f), dp(8f), dp(7f))
            elevation = dp(8f).toFloat()
        }

        val dotBg = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(Color.parseColor("#10B981"))
        }
        val dot = View(this).apply {
            background = dotBg
        }
        root.addView(
            dot,
            LinearLayout.LayoutParams(dp(8f), dp(8f)).apply {
                rightMargin = dp(8f)
            },
        )

        val textCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val maxTextWidthPx = dp(176f)
        val titleTv = TextView(this).apply {
            text = titleStr
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTypeface(typeface, Typeface.BOLD)
            isSingleLine = true
            ellipsize = TextUtils.TruncateAt.END
            maxWidth = maxTextWidthPx
        }
        val subTv = TextView(this).apply {
            text = activityText
            setTextColor(Color.parseColor("#A7F3D0"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10.5f)
            isSingleLine = true
            ellipsize = TextUtils.TruncateAt.END
            maxWidth = maxTextWidthPx
        }
        textCol.addView(titleTv)
        textCol.addView(subTv)
        root.addView(
            textCol,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                rightMargin = dp(8f)
            },
        )

        val collapseBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#334155"))
        }
        val collapseBtn = TextView(this).apply {
            text = "收起"
            setTextColor(Color.parseColor("#E2E8F0"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            setTypeface(typeface, Typeface.BOLD)
            isSingleLine = true
            background = collapseBg
            setPadding(dp(9f), dp(5f), dp(9f), dp(5f))
            setOnClickListener {
                userCollapsedDuringSession.set(true)
                userExpandedDuringSession.set(false)
                refreshOverlaysOnMain()
            }
        }
        root.addView(
            collapseBtn,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                rightMargin = dp(6f)
            },
        )

        val btnBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#DC2626"))
        }
        val disconnectBtn = TextView(this).apply {
            text = "断开"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            setTypeface(typeface, Typeface.BOLD)
            isSingleLine = true
            background = btnBg
            setPadding(dp(11f), dp(5f), dp(11f), dp(5f))
            setOnClickListener {
                triggerEmergencyDisconnect("mobile_overlay_disconnect")
            }
        }
        root.addView(disconnectBtn)

        val params = WindowManager.LayoutParams(
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            desiredFlags,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
            x = lastExpandedX ?: 0
            y = lastExpandedY ?: dp(42f)
        }

        // Allow local phone owner to drag the floating capsule anywhere so it never obstructs UI
        var downRawX = 0f
        var downRawY = 0f
        var startParamX = 0
        var startParamY = 0
        var dragging = false
        root.setOnTouchListener { _, ev ->
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    downRawX = ev.rawX
                    downRawY = ev.rawY
                    startParamX = params.x
                    startParamY = params.y
                    dragging = false
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = (ev.rawX - downRawX).toInt()
                    val dy = (ev.rawY - downRawY).toInt()
                    if (!dragging && (abs(dx) > dp(6f) || abs(dy) > dp(6f))) {
                        dragging = true
                    }
                    if (dragging) {
                        params.x = startParamX + dx
                        params.y = (startParamY + dy).coerceAtLeast(dp(16f))
                        lastExpandedX = params.x
                        lastExpandedY = params.y
                        runCatching { wm.updateViewLayout(root, params) }
                    }
                    true
                }
                else -> dragging
            }
        }

        runCatching {
            wm.addView(root, params)
            guardOverlayView = root
            guardOverlayMode = "active"
            guardTitleView = titleTv
            guardSubView = subTv
            guardApproveBtn = null
            guardRejectBtn = null
            guardMiniDotView = null
            guardLayoutParams = params
        }
    }

    private fun showOrUpdateMiniGuardOverlayImmediate(activeCount: Int, standbyOnly: Boolean) {
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        val expectedMode = if (standbyOnly) "mini_standby" else "mini_active"
        val desiredFlags = guardWindowFlags()
        val existing = guardOverlayView
        if (existing != null && guardOverlayMode == expectedMode) {
            val lp = guardLayoutParams
            if (lp != null && lp.flags != desiredFlags) {
                lp.flags = desiredFlags
                runCatching { wm.updateViewLayout(existing, lp) }
            }
            return
        }
        if (existing != null) {
            hideGuardOverlayImmediate()
        }

        val sizePx = if (standbyOnly) dp(26f) else dp(34f)
        val dotSizePx = if (standbyOnly) dp(8f) else dp(11f)
        val orbBg = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(
                if (standbyOnly) Color.parseColor("#990F172A") else Color.parseColor("#EB0F172A"),
            )
            setStroke(
                dp(1.2f).coerceAtLeast(1),
                if (standbyOnly) Color.parseColor("#8038BDF8") else Color.parseColor("#CC10B981"),
            )
        }
        val dotBg = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(
                if (standbyOnly) Color.parseColor("#38BDF8") else Color.parseColor("#10B981"),
            )
        }
        val root = FrameLayout(this).apply {
            background = orbBg
            elevation = dp(6f).toFloat()
            alpha = if (standbyOnly) 0.72f else 0.95f
        }
        val dot = View(this).apply {
            background = dotBg
        }
        root.addView(
            dot,
            FrameLayout.LayoutParams(dotSizePx, dotSizePx, Gravity.CENTER),
        )

        val params = WindowManager.LayoutParams(
            sizePx,
            sizePx,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            desiredFlags,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.END
            x = lastMiniX ?: dp(6f)
            y = lastMiniY ?: dp(140f)
        }

        var downRawX = 0f
        var downRawY = 0f
        var startParamX = 0
        var startParamY = 0
        var dragging = false
        root.setOnTouchListener { _, ev ->
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    downRawX = ev.rawX
                    downRawY = ev.rawY
                    startParamX = params.x
                    startParamY = params.y
                    dragging = false
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dxFromStart = (ev.rawX - downRawX).toInt()
                    val dyFromStart = (ev.rawY - downRawY).toInt()
                    if (!dragging && (abs(dxFromStart) > dp(6f) || abs(dyFromStart) > dp(6f))) {
                        dragging = true
                    }
                    if (dragging) {
                        // Gravity.END: dragging left increases right-edge offset `x`.
                        params.x = (startParamX - dxFromStart).coerceAtLeast(0)
                        params.y = (startParamY + dyFromStart).coerceAtLeast(dp(16f))
                        lastMiniX = params.x
                        lastMiniY = params.y
                        runCatching { wm.updateViewLayout(root, params) }
                    }
                    true
                }
                MotionEvent.ACTION_UP -> {
                    if (!dragging) {
                        if (activeCount > 0) {
                            userCollapsedDuringSession.set(false)
                            userExpandedDuringSession.set(true)
                            refreshOverlaysOnMain()
                        } else {
                            val launch = packageManager.getLaunchIntentForPackage(packageName)?.apply {
                                addFlags(
                                    Intent.FLAG_ACTIVITY_NEW_TASK or
                                        Intent.FLAG_ACTIVITY_SINGLE_TOP,
                                )
                            }
                            if (launch != null) {
                                runCatching { startActivity(launch) }
                            }
                        }
                    }
                    true
                }
                else -> dragging
            }
        }

        runCatching {
            wm.addView(root, params)
            guardOverlayView = root
            guardOverlayMode = expectedMode
            guardTitleView = null
            guardSubView = null
            guardApproveBtn = null
            guardRejectBtn = null
            guardMiniDotView = dot
            guardLayoutParams = params
        }
    }

    private fun hideGuardOverlay() {
        mainHandler.post { hideGuardOverlayImmediate() }
    }

    private fun hideGuardOverlayImmediate() {
        val view = guardOverlayView ?: return
        guardOverlayView = null
        guardOverlayMode = ""
        guardTitleView = null
        guardSubView = null
        guardApproveBtn = null
        guardRejectBtn = null
        guardMiniDotView = null
        guardLayoutParams = null
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        runCatching { wm.removeViewImmediate(view) }
    }

    private fun showOrUpdateBlackoutOverlayImmediate(peerName: String, activityText: String) {
        val hintStr = "KuKu 远程隐私防窥托管中 · $peerName ($activityText) · 连按两次音量下键立即断开"
        if (blackoutView != null) {
            blackoutHintView?.text = hintStr
            return
        }
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        val container = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
        }
        val hint = TextView(this).apply {
            text = hintStr
            setTextColor(0x44FFFFFF)
            textSize = 11f
            gravity = Gravity.CENTER
            setPadding(dp(16f), dp(12f), dp(16f), dp(28f))
        }
        container.addView(
            hint,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL,
            ),
        )
        val params = WindowManager.LayoutParams(
            WindowManager.LayoutParams.MATCH_PARENT,
            WindowManager.LayoutParams.MATCH_PARENT,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.OPAQUE,
        )
        runCatching {
            wm.addView(container, params)
            blackoutView = container
            blackoutHintView = hint
        }
    }

    private fun hideBlackoutOverlay() {
        mainHandler.post { hideBlackoutOverlayImmediate() }
    }

    private fun hideBlackoutOverlayImmediate() {
        val view = blackoutView ?: return
        blackoutView = null
        blackoutHintView = null
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        runCatching { wm.removeViewImmediate(view) }
    }

    private fun showOrUpdateSafetyNoticeOverlayImmediate() {
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        val canDontRemind = safetyNoticeAllowDontRemind && safetyNoticePeerKey.isNotBlank()
        if (canDontRemind && isPeerSuppressed(this, safetyNoticePeerKey)) {
            hideSafetyNoticeOverlayImmediate()
            return
        }
        val titleText = safetyNoticeTitle.ifBlank { "远程控制安全提醒" }
        val bodyText = safetyNoticeBody
        if (safetyNoticeView != null) {
            if (safetyNoticeShowingDontRemind == canDontRemind) {
                safetyNoticeTitleView?.text = titleText
                safetyNoticeBodyView?.text = bodyText
                return
            }
            hideSafetyNoticeOverlayImmediate()
        }

        val isHigh = safetyNoticeLevel.equals("high", ignoreCase = true) ||
            safetyNoticeLevel.equals("critical", ignoreCase = true)
        val strokeColor = if (isHigh) Color.parseColor("#EF4444") else Color.parseColor("#F59E0B")
        val bg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(14f).toFloat()
            setColor(Color.parseColor("#F5111827"))
            setStroke(dp(1.5f).coerceAtLeast(2), strokeColor)
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = bg
            setPadding(dp(14f), dp(12f), dp(14f), dp(12f))
            elevation = dp(12f).toFloat()
        }

        val titleTv = TextView(this).apply {
            text = titleText
            setTextColor(if (isHigh) Color.parseColor("#FCA5A5") else Color.parseColor("#FDE68A"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            setTypeface(typeface, Typeface.BOLD)
        }
        val bodyTv = TextView(this).apply {
            text = bodyText
            setTextColor(Color.parseColor("#F8FAFC"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f)
            setPadding(0, dp(6f), 0, dp(10f))
        }
        root.addView(titleTv)
        root.addView(bodyTv)

        val btnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
        }
        val ackBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#334155"))
        }
        val ackBtn = TextView(this).apply {
            text = "我已确认安全，继续"
            setTextColor(Color.parseColor("#E2E8F0"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTypeface(typeface, Typeface.BOLD)
            background = ackBg
            setPadding(dp(12f), dp(7f), dp(12f), dp(7f))
            setOnClickListener {
                safetyNoticeAckedRankDuringSession = maxOf(
                    safetyNoticeAckedRankDuringSession,
                    safetyNoticeSeverityRank(safetyNoticeLevel),
                )
                clearSessionSafetyNotice()
            }
        }
        val stopBg = GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = dp(999f).toFloat()
            setColor(Color.parseColor("#DC2626"))
        }
        val stopBtn = TextView(this).apply {
            text = "立即断开远程控制"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTypeface(typeface, Typeface.BOLD)
            background = stopBg
            setPadding(dp(12f), dp(7f), dp(12f), dp(7f))
            setOnClickListener {
                triggerEmergencyDisconnect("safety_notice_disconnect")
            }
        }
        btnRow.addView(
            ackBtn,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                rightMargin = dp(8f)
            },
        )
        btnRow.addView(stopBtn)
        root.addView(btnRow)

        if (canDontRemind) {
            val peerToSuppress = safetyNoticePeerKey
            val dontRemindRow = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.END
                setPadding(0, dp(8f), 0, 0)
            }
            val dontRemindBg = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dp(999f).toFloat()
                setColor(Color.TRANSPARENT)
                setStroke(dp(1f).coerceAtLeast(1), Color.parseColor("#64748B"))
            }
            val dontRemindBtn = TextView(this).apply {
                text = "此常用设备不再提醒"
                setTextColor(Color.parseColor("#CBD5E1"))
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
                background = dontRemindBg
                setPadding(dp(12f), dp(5f), dp(12f), dp(5f))
                setOnClickListener {
                    suppressPeerForever(this@KukuAccessibilityService, peerToSuppress)
                    safetyNoticeAckedRankDuringSession = maxOf(
                        safetyNoticeAckedRankDuringSession,
                        safetyNoticeSeverityRank(safetyNoticeLevel),
                    )
                    clearSessionSafetyNotice()
                }
            }
            dontRemindRow.addView(dontRemindBtn)
            root.addView(dontRemindRow)
        }

        val (dispW, _) = realDisplaySize()
        val params = WindowManager.LayoutParams(
            (dispW * 0.90f).toInt().coerceAtMost(dp(420f)),
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
            y = dp(96f)
        }

        runCatching {
            wm.addView(root, params)
            safetyNoticeView = root
            safetyNoticeTitleView = titleTv
            safetyNoticeBodyView = bodyTv
            safetyNoticeShowingDontRemind = canDontRemind
        }
    }

    private fun hideSafetyNoticeOverlayImmediate() {
        val view = safetyNoticeView ?: return
        safetyNoticeView = null
        safetyNoticeTitleView = null
        safetyNoticeBodyView = null
        safetyNoticeShowingDontRemind = false
        val wm = getSystemService(WINDOW_SERVICE) as? WindowManager ?: return
        runCatching { wm.removeViewImmediate(view) }
    }

    companion object {
        const val ACTION_EMERGENCY_DISCONNECT = "com.kukuvm.remote.agent.ACTION_EMERGENCY_DISCONNECT"
        private const val DOUBLE_PRESS_WINDOW_MS = 500L

        @Volatile
        var instance: KukuAccessibilityService? = null
            private set

        @Volatile
        private var latestControllerName: String = ""

        @Volatile
        private var latestActivityLabel: String = ""

        @Volatile
        private var pendingApprovalRequestId: String = ""

        @Volatile
        private var pendingApprovalClientName: String = ""

        @Volatile
        private var pendingApprovalClientPlatform: String = ""

        @Volatile
        private var overlayMode: String = "expanded"

        @Volatile
        private var pendingApprovalExpiresAtMs: Long = 0L

        @Volatile
        private var safetyNoticeLevel: String = ""

        @Volatile
        private var safetyNoticeTitle: String = ""

        @Volatile
        private var safetyNoticeBody: String = ""

        @Volatile
        private var safetyNoticeRequireAck: Boolean = false

        @Volatile
        private var safetyNoticeAllowDontRemind: Boolean = false

        @Volatile
        private var safetyNoticePeerKey: String = ""

        @Volatile
        private var safetyNoticeAckedRankDuringSession: Int = 0

        private const val SAFETY_NOTICE_PREFS = "kuku_safety_notice_prefs"
        private const val KEY_SUPPRESSED_PEERS = "suppressed_peer_keys"
        private const val MAX_SUPPRESSED_PEERS = 64

        private fun isPeerSuppressed(context: Context?, peerKey: String): Boolean {
            val cleanKey = peerKey.trim()
            if (context == null || cleanKey.isEmpty()) return false
            return runCatching {
                val prefs = context.getSharedPreferences(SAFETY_NOTICE_PREFS, Context.MODE_PRIVATE)
                val set = prefs.getStringSet(KEY_SUPPRESSED_PEERS, null)
                set?.contains(cleanKey) == true
            }.getOrDefault(false)
        }

        private fun suppressPeerForever(context: Context?, peerKey: String) {
            val cleanKey = peerKey.trim()
            if (context == null || cleanKey.isEmpty()) return
            runCatching {
                val prefs = context.getSharedPreferences(SAFETY_NOTICE_PREFS, Context.MODE_PRIVATE)
                val updated = LinkedHashSet<String>()
                prefs.getStringSet(KEY_SUPPRESSED_PEERS, null)?.let { existing ->
                    for (entry in existing) {
                        if (updated.size >= MAX_SUPPRESSED_PEERS - 1) break
                        if (entry.isNotBlank() && entry != cleanKey) {
                            updated.add(entry)
                        }
                    }
                }
                updated.add(cleanKey)
                prefs.edit().putStringSet(KEY_SUPPRESSED_PEERS, updated).apply()
            }
        }

        private fun safetyNoticeSeverityRank(level: String): Int {
            val norm = level.trim()
            return if (
                norm.equals("critical", ignoreCase = true) ||
                norm.equals("high", ignoreCase = true) ||
                norm.equals("block", ignoreCase = true)
            ) {
                2
            } else {
                1
            }
        }

        private val serviceConnected = AtomicBoolean(false)
        private val activeRemoteSessions = AtomicInteger(0)
        private val standbyKeepAlive = AtomicBoolean(false)
        private val userCollapsedDuringSession = AtomicBoolean(false)
        private val userExpandedDuringSession = AtomicBoolean(false)
        private val blackoutEnabled = AtomicBoolean(false)
        private val disconnectListeners = CopyOnWriteArraySet<(String) -> Unit>()
        private val approvalDecisionListeners = CopyOnWriteArraySet<(String, Boolean) -> Unit>()

        fun isConnected(): Boolean = serviceConnected.get()

        fun activeSessionCount(): Int = activeRemoteSessions.get()

        fun isBlackoutActive(): Boolean = blackoutEnabled.get()

        fun shouldShowStandbyMiniOverlay(): Boolean =
            overlayMode == "keep_alive_mini" &&
                (standbyKeepAlive.get() || KukuMediaProjectionService.isCapturing())

        fun hasActivePendingApproval(): Boolean =
            pendingApprovalRequestId.isNotBlank() &&
                pendingApprovalExpiresAtMs > System.currentTimeMillis()

        fun updateRemoteGuardState(
            count: Int,
            controllerName: String,
            activityLabel: String,
            overlayMode: String = "expanded",
            standbyActive: Boolean = false,
            pendingRequestId: String = "",
            pendingClientName: String = "",
            pendingClientPlatform: String = "",
            pendingExpiresAtMs: Long = 0L,
        ) {
            val cleanCount = count.coerceAtLeast(0)
            val prevCount = activeRemoteSessions.getAndSet(cleanCount)
            val normMode = when (overlayMode.trim()) {
                "collapsed" -> "collapsed"
                "keep_alive_mini" -> "keep_alive_mini"
                else -> "expanded"
            }
            if (this.overlayMode != normMode) {
                this.overlayMode = normMode
                userCollapsedDuringSession.set(false)
                userExpandedDuringSession.set(false)
            }
            if (prevCount == 0 && cleanCount > 0) {
                userCollapsedDuringSession.set(false)
                userExpandedDuringSession.set(false)
            }
            standbyKeepAlive.set(standbyActive)
            latestControllerName = controllerName
            latestActivityLabel = activityLabel
            if (pendingRequestId.isNotBlank() && pendingExpiresAtMs > System.currentTimeMillis()) {
                pendingApprovalRequestId = pendingRequestId
                pendingApprovalClientName = pendingClientName
                pendingApprovalClientPlatform = pendingClientPlatform
                pendingApprovalExpiresAtMs = pendingExpiresAtMs
            } else {
                pendingApprovalRequestId = ""
                pendingApprovalClientName = ""
                pendingApprovalClientPlatform = ""
                pendingApprovalExpiresAtMs = 0L
            }
            if (cleanCount <= 0) {
                blackoutEnabled.set(false)
                userCollapsedDuringSession.set(false)
                userExpandedDuringSession.set(false)
                safetyNoticeAckedRankDuringSession = 0
                safetyNoticeLevel = ""
                safetyNoticeTitle = ""
                safetyNoticeBody = ""
                safetyNoticeRequireAck = false
                safetyNoticeAllowDontRemind = false
                safetyNoticePeerKey = ""
                SensitiveAppPrivacyShield.reset()
                instance?.synthesizer?.releaseAllPointers()
            }
            instance?.refreshOverlaysOnMain()
        }

        fun showSessionSafetyNotice(
            level: String,
            title: String,
            body: String,
            requireAck: Boolean,
            allowDontRemind: Boolean = false,
            peerKey: String = "",
        ) {
            val cleanPeerKey = peerKey.trim()
            if (allowDontRemind &&
                cleanPeerKey.isNotEmpty() &&
                isPeerSuppressed(instance?.applicationContext, cleanPeerKey)
            ) {
                return
            }
            val incomingRank = safetyNoticeSeverityRank(level)
            val ackedRank = safetyNoticeAckedRankDuringSession
            if (activeRemoteSessions.get() > 0 &&
                ackedRank >= incomingRank &&
                (!requireAck || ackedRank >= 2)
            ) {
                return
            }
            safetyNoticeLevel = level.trim()
            safetyNoticeTitle = title.trim()
            safetyNoticeBody = body.trim()
            safetyNoticeRequireAck = requireAck
            safetyNoticeAllowDontRemind = allowDontRemind
            safetyNoticePeerKey = cleanPeerKey
            instance?.refreshOverlaysOnMain()
        }

        fun clearSessionSafetyNotice() {
            safetyNoticeLevel = ""
            safetyNoticeTitle = ""
            safetyNoticeBody = ""
            safetyNoticeRequireAck = false
            safetyNoticeAllowDontRemind = false
            safetyNoticePeerKey = ""
            instance?.refreshOverlaysOnMain()
        }

        fun refreshShieldState() {
            if (SensitiveAppPrivacyShield.isShieldActive() && activeRemoteSessions.get() > 0) {
                instance?.synthesizer?.releaseAllPointers()
            }
            instance?.refreshOverlaysOnMain()
        }

        fun setRemoteSessionActiveCount(count: Int) {
            updateRemoteGuardState(
                count,
                latestControllerName,
                latestActivityLabel,
                overlayMode,
                standbyKeepAlive.get(),
                pendingApprovalRequestId,
                pendingApprovalClientName,
                pendingApprovalClientPlatform,
                pendingApprovalExpiresAtMs,
            )
        }

        fun setBlackoutState(enabled: Boolean) {
            if (enabled) {
                blackoutEnabled.set(false)
                instance?.refreshOverlaysOnMain()
                return
            }
            blackoutEnabled.set(false)
            instance?.refreshOverlaysOnMain()
        }

        fun registerEmergencyDisconnectListener(listener: (String) -> Unit) {
            disconnectListeners.add(listener)
        }

        fun unregisterEmergencyDisconnectListener(listener: (String) -> Unit) {
            disconnectListeners.remove(listener)
        }

        fun registerApprovalDecisionListener(listener: (String, Boolean) -> Unit) {
            approvalDecisionListeners.add(listener)
        }

        fun submitApprovalDecision(requestId: String, accepted: Boolean) {
            val cleanId = requestId.trim()
            if (cleanId.isEmpty()) return
            if (pendingApprovalRequestId == cleanId) {
                pendingApprovalRequestId = ""
                pendingApprovalExpiresAtMs = 0L
            }
            instance?.refreshOverlaysOnMain()
            approvalDecisionListeners.forEach { listener ->
                runCatching { listener(cleanId, accepted) }
            }
        }

        fun triggerEmergencyDisconnect(reason: String) {
            activeRemoteSessions.set(0)
            blackoutEnabled.set(false)
            userCollapsedDuringSession.set(false)
            userExpandedDuringSession.set(false)
            latestControllerName = ""
            latestActivityLabel = ""
            pendingApprovalRequestId = ""
            pendingApprovalExpiresAtMs = 0L
            if (reason == "notification_stop_button" || reason == "media_projection_stopped") {
                standbyKeepAlive.set(false)
            }
            safetyNoticeLevel = ""
            safetyNoticeTitle = ""
            safetyNoticeBody = ""
            safetyNoticeRequireAck = false
            SensitiveAppPrivacyShield.reset()
            instance?.refreshOverlaysOnMain()
            instance?.hideBlackoutOverlay()
            instance?.synthesizer?.releaseAllPointers()
            instance?.let { svc ->
                svc.sendBroadcast(
                    Intent(ACTION_EMERGENCY_DISCONNECT).apply {
                        `package` = svc.packageName
                        putExtra("reason", reason)
                    },
                )
            }
            disconnectListeners.forEach { listener ->
                runCatching { listener(reason) }
            }
        }
    }
}
