package com.hyperservo.app.xposed

import android.content.Context
import android.os.PowerManager
import de.robv.android.xposed.IXposedHookLoadPackage
import de.robv.android.xposed.XC_MethodHook
import de.robv.android.xposed.XC_MethodHook.MethodHookParam
import de.robv.android.xposed.XposedBridge
import de.robv.android.xposed.XposedHelpers
import de.robv.android.xposed.callbacks.XC_LoadPackage
import java.io.File
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.Executors
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class FgHook : IXposedHookLoadPackage {
    private val writeLock = Any()
    private val heartbeatStarted = AtomicBoolean(false)
    // beta.3: bounded queue (8) + discard-oldest coalescing, never unbounded backlog in system_server
    private val writeExecutor = ThreadPoolExecutor(
        1, 1, 0L, TimeUnit.MILLISECONDS, ArrayBlockingQueue(8),
        { r -> Thread(r, "HyperServo-FgWriter").apply { isDaemon = true } },
        ThreadPoolExecutor.DiscardOldestPolicy()
    )
    @Volatile private var failCount: Int = 0
    @Volatile private var nextRetryMs: Long = 0L

    @Volatile
    private var lastPkg: String = ""
    @Volatile
    private var lastWriteMs: Long = 0L
    private val loggedOk = AtomicBoolean(false)
    private val loggedErr = AtomicBoolean(false)

    private fun isScreenInteractive(): Boolean {
        return try {
            val atClass = Class.forName("android.app.ActivityThread")
            val app = atClass.getMethod("currentApplication").invoke(null) as? Context
            val pm = app?.getSystemService(Context.POWER_SERVICE) as? PowerManager
            pm?.isInteractive ?: true
        } catch (_: Throwable) {
            true
        }
    }

    private fun isOverlayPkg(pkg: String): Boolean {
        return when (pkg) {
            "com.android.systemui",
            "miui.systemui.plugin",
            "com.miui.systemui.plugin",
            "com.miui.controlcenter",
            "com.miui.notification",
            "com.miui.freeform",
            "com.miui.aod",
            "com.xiaomi.misettings",
            "com.miui.securitycenter",
            "com.xiaomi.joyose",
            "com.xiaomi.gamecenter.sdk.service",
            "com.android.permissioncontroller",
            "com.google.android.permissioncontroller",
            "com.lbe.security.miui",
            "com.sohu.inputmethod.sogou.xiaomi",
            "com.baidu.input_mi",
            "com.iflytek.inputmethod.miui",
            "com.google.android.inputmethod.latin",
            "com.tencent.wetype" -> true
            else -> false
        }
    }

    private fun writeFg(pkg: String?, force: Boolean = false) {
        if (pkg.isNullOrEmpty() || isOverlayPkg(pkg)) return
        val nowCheck = System.currentTimeMillis()
        if (!force && pkg == lastPkg && (nowCheck - lastWriteMs) < 30_000L) return
        if (nowCheck < nextRetryMs) return // beta.3: failure backoff, no retry storm
        writeExecutor.execute {
            synchronized(writeLock) {
                val now = System.currentTimeMillis()
                if (!force && pkg == lastPkg && (now - lastWriteMs) < 30_000L) return@synchronized
                try {
                    val payload = "$pkg|$now\n"
                    val target = File("/data/system/hyperservo_fg")
                    val tmp = File("/data/system/hyperservo_fg.tmp")
                    tmp.writeText(payload)
                    tmp.setReadable(true, false)
                    if (!tmp.renameTo(target)) {
                        target.writeText(payload)
                        target.setReadable(true, false)
                    }
                    lastPkg = pkg
                    lastWriteMs = now
                    failCount = 0
                    nextRetryMs = 0L
                    if (loggedOk.compareAndSet(false, true)) {
                        XposedBridge.log("HyperServo-FgHook: first write ok -> $pkg")
                    }
                } catch (t: Throwable) {
                    // beta.3: exponential backoff 5s..5min on write failure
                    failCount = (failCount + 1).coerceAtMost(6)
                    nextRetryMs = System.currentTimeMillis() + (5_000L shl (failCount - 1)).coerceAtMost(300_000L)
                    if (loggedErr.compareAndSet(false, true)) {
                        XposedBridge.log("HyperServo-FgHook writeFg error: $t")
                    }
                }
            }
        }
    }

    private fun startScreenOnHeartbeat() {
        if (!heartbeatStarted.compareAndSet(false, true)) return
        try {
            val scheduler = Executors.newSingleThreadScheduledExecutor { r ->
                Thread(r, "HyperServo-FgHeartbeat").apply { isDaemon = true }
            }
            scheduler.scheduleWithFixedDelay({
                try {
                    val pkg = lastPkg
                    if (pkg.isEmpty()) return@scheduleWithFixedDelay
                    if (!isScreenInteractive()) return@scheduleWithFixedDelay
                    val now = System.currentTimeMillis()
                    if ((now - lastWriteMs) >= 60_000L) {
                        writeFg(pkg, force = true)
                    }
                } catch (_: Throwable) {}
            }, 60L, 60L, TimeUnit.SECONDS)
            XposedBridge.log("HyperServo-FgHook: screen-on heartbeat started (60s)")
        } catch (t: Throwable) {
            XposedBridge.log("HyperServo-FgHook heartbeat error: $t")
        }
    }

    private fun extractPkg(record: Any?): String? {
        if (record == null) return null
        return try {
            XposedHelpers.getObjectField(record, "packageName") as? String
        } catch (_: Throwable) {
            null
        }
    }

    override fun handleLoadPackage(lpparam: XC_LoadPackage.LoadPackageParam) {
        if (lpparam.packageName != "android") return
        var total = 0

        // 1) Android 11-17 / HyperOS: ActivityRecord.setState(State.RESUMED, reason)
        try {
            val arClass = XposedHelpers.findClass(
                "com.android.server.wm.ActivityRecord",
                lpparam.classLoader
            )
            val h1 = XposedBridge.hookAllMethods(
                arClass,
                "setState",
                object : XC_MethodHook() {
                    override fun afterHookedMethod(param: MethodHookParam) {
                        val st = param.args.firstOrNull()?.toString() ?: return
                        if (st == "RESUMED") {
                            writeFg(extractPkg(param.thisObject))
                        }
                    }
                }
            )
            total += h1.size
            XposedBridge.log("HyperServo-FgHook: ActivityRecord.setState hooked x${h1.size}")
        } catch (t: Throwable) {
            XposedBridge.log("HyperServo-FgHook setState error: $t")
        }

        // 2) Dual-hook: ActivityTaskManagerService.setResumedActivityUncheckLocked(ActivityRecord, String)
        // Always attach alongside setState so HyperOS 4 / Android 17 enum/method changes cannot silence FgHook
        run {
            try {
                val atmsClass = XposedHelpers.findClass(
                    "com.android.server.wm.ActivityTaskManagerService",
                    lpparam.classLoader
                )
                val h2 = XposedBridge.hookAllMethods(
                    atmsClass,
                    "setResumedActivityUncheckLocked",
                    object : XC_MethodHook() {
                        override fun afterHookedMethod(param: MethodHookParam) {
                            writeFg(extractPkg(param.args.firstOrNull()))
                        }
                    }
                )
                total += h2.size
                XposedBridge.log("HyperServo-FgHook: ATMS.setResumedActivityUncheckLocked hooked x${h2.size}")
            } catch (t: Throwable) {
                XposedBridge.log("HyperServo-FgHook ATMS error: $t")
            }
        }

        // 3) Legacy fallback: ActivityRecord.activityResumed
        if (total == 0) {
            try {
                val arClass = XposedHelpers.findClass(
                    "com.android.server.wm.ActivityRecord",
                    lpparam.classLoader
                )
                val h3 = XposedBridge.hookAllMethods(
                    arClass,
                    "activityResumed",
                    object : XC_MethodHook() {
                        override fun afterHookedMethod(param: MethodHookParam) {
                            writeFg(extractPkg(param.thisObject))
                        }
                    }
                )
                total += h3.size
                XposedBridge.log("HyperServo-FgHook: ActivityRecord.activityResumed hooked x${h3.size}")
            } catch (t: Throwable) {
                XposedBridge.log("HyperServo-FgHook activityResumed error: $t")
            }
        }

        if (total > 0) {
            startScreenOnHeartbeat()
        }
    }
}
