package app.islet.companion

import android.Manifest
import android.content.ClipboardManager
import android.content.ContentUris
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.database.ContentObserver
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.Settings
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.concurrent.thread

/** New screenshots on this phone go to the PC (Settings → Screenshots; needs the photos permission). */
object Screenshots {
    private var observer: ContentObserver? = null
    private var lastId = -1L

    fun allowed(c: Context) = c.checkSelfPermission(
        if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_IMAGES else Manifest.permission.READ_EXTERNAL_STORAGE,
    ) == PackageManager.PERMISSION_GRANTED

    fun permission() = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_IMAGES else Manifest.permission.READ_EXTERNAL_STORAGE

    fun start(c: Context) {
        if (observer != null || !Prefs.screenshots(c) || !allowed(c)) return
        val app = c.applicationContext
        lastId = newest(app)?.first ?: -1L // only screenshots taken from now on
        observer = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) {
                thread(isDaemon = true) { check(app) }
            }
        }.also { app.contentResolver.registerContentObserver(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true, it) }
    }

    fun stop(c: Context) {
        observer?.let { c.applicationContext.contentResolver.unregisterContentObserver(it) }
        observer = null
    }

    /** Newest finished screenshot: (id, name, size). */
    private fun newest(c: Context): Triple<Long, String, Long>? = runCatching {
        c.contentResolver.query(
            MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
            arrayOf(MediaStore.Images.Media._ID, MediaStore.Images.Media.DISPLAY_NAME, MediaStore.Images.Media.SIZE),
            "${MediaStore.Images.Media.RELATIVE_PATH} LIKE ? AND ${MediaStore.Images.Media.IS_PENDING} = 0",
            arrayOf("%Screenshots%"),
            "${MediaStore.Images.Media._ID} DESC",
        )?.use { if (it.moveToFirst()) Triple(it.getLong(0), it.getString(1), it.getLong(2)) else null }
    }.getOrNull()

    @Synchronized private fun check(c: Context) {
        val (id, name, size) = newest(c) ?: return
        if (id <= lastId || size <= 0) return
        lastId = id
        if (Link.state != Link.State.Connected) return
        val uri = ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id)
        val stream = runCatching { c.contentResolver.openInputStream(uri) }.getOrNull() ?: return
        Link.sendFiles(listOf(Link.Outgoing(name, size, stream, Item.Kind.Screenshot)), quiet = true)
    }
}

/**
 * Automatic clipboard from this phone. Android 10+ lets only the app in front (or the keyboard)
 * read the clipboard, so:
 * - while Islet is open, copies go to the PC at once (MainActivity);
 * - always-on mode, the way KDE Connect does it: with the one-time "READ_LOGS" permission
 *   (granted over USB) Islet sees the system note that a copy happened, and with "display over
 *   other apps" it steps in front for a split second to read and send it.
 */
object AutoClip {
    @Volatile private var running = false
    private var proc: Process? = null
    private var appCtx: Context? = null
    @Volatile private var lastPop = 0L

    /** A copy happened somewhere. Android won't let a background app read it, but with
     *  "display over other apps" Islet may step in front for a split second and read it. */
    private val listener = ClipboardManager.OnPrimaryClipChangedListener {
        android.util.Log.i("Islet", "clipboard changed (background)")
        appCtx?.let { pop(it) }
    }

    private fun pop(app: Context) {
        val now = android.os.SystemClock.uptimeMillis()
        if (now - lastPop < 400 || Link.state != Link.State.Connected) return // one copy, one hop
        lastPop = now
        runCatching {
            app.startActivity(
                Intent(app, ClipboardActivity::class.java)
                    .putExtra("auto", true)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_ANIMATION),
            )
        }
    }

    fun canRead(c: Context) = c.checkSelfPermission(Manifest.permission.READ_LOGS) == PackageManager.PERMISSION_GRANTED

    fun canOverlay(c: Context) = Settings.canDrawOverlays(c)

    fun ready(c: Context) = canRead(c) && canOverlay(c)

    fun start(c: Context) {
        android.util.Log.i("Islet", "always-on clipboard: running=$running auto=${Prefs.autoClip(c)} logs=${canRead(c)} overlay=${canOverlay(c)}")
        if (running || !Prefs.autoClip(c) || !ready(c)) return
        val app = c.applicationContext
        appCtx = app
        running = true
        // Being registered is what makes the system log "denying clipboard access to <us>" on each copy.
        Handler(Looper.getMainLooper()).post {
            app.getSystemService(ClipboardManager::class.java).addPrimaryClipChangedListener(listener)
            android.util.Log.i("Islet", "always-on clipboard: listening")
        }
        thread(name = "islet-autoclip", isDaemon = true) {
            val since = SimpleDateFormat("MM-dd HH:mm:ss.SSS", Locale.US).format(Date())
            runCatching {
                val p = Runtime.getRuntime().exec(arrayOf("logcat", "-T", since, "ClipboardService:E", "*:S"))
                proc = p
                p.inputStream.bufferedReader().useLines { lines ->
                    for (line in lines) {
                        if (!running) break
                        if (line.contains(app.packageName)) pop(app)
                    }
                }
            }
            running = false
        }
    }

    fun stop(c: Context) {
        running = false
        runCatching { proc?.destroy() }
        proc = null
        Handler(Looper.getMainLooper()).post {
            runCatching { c.applicationContext.getSystemService(ClipboardManager::class.java).removePrimaryClipChangedListener(listener) }
        }
    }

    /** What the PC runs over USB to grant always-on mode. */
    fun adbCommand(c: Context) = "adb shell pm grant ${c.packageName} android.permission.READ_LOGS"
}
