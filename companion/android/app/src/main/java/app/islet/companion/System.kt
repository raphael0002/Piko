package app.islet.companion

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.webkit.MimeTypeMap

/** Puts text from the PC on this phone's clipboard (Android allows writing from the background). */
object Clip {
    private val main = Handler(Looper.getMainLooper())

    fun set(c: Context, text: String) = main.post {
        c.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Perch", text))
        Prefs.setClipSeen(c, System.currentTimeMillis() + 1_000) // came from the PC: in sync
    }
}

/** Files from the PC land in Downloads/Perch, visible to every app. */
object Downloads {
    fun mime(name: String): String =
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: "application/octet-stream"

    fun create(c: Context, name: String): Uri {
        val v = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(MediaStore.MediaColumns.MIME_TYPE, mime(name))
            put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/Perch")
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        return c.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, v) ?: error("can't save")
    }

    fun publish(c: Context, uri: Uri) {
        c.contentResolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
    }

    fun discard(c: Context, uri: Uri) {
        runCatching { c.contentResolver.delete(uri, null, null) }
    }
}

object Notify {
    const val LINK_ID = 1
    private var next = 100

    fun channels(c: Context) {
        val nm = c.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel("link", "Connection to your PC", NotificationManager.IMPORTANCE_MIN).apply {
                description = "Keeps the link to Perch open; tap Send clipboard to copy to the PC"
                setShowBadge(false)
            },
        )
        nm.createNotificationChannel(NotificationChannel("events", "Files and messages from your PC", NotificationManager.IMPORTANCE_DEFAULT))
        nm.createNotificationChannel(
            NotificationChannel("transfer", "Transfers in progress", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
        )
    }

    private fun nextId() = synchronized(this) { next++ }

    /** A transfer's progress bar: only for big files, at most 5 updates a second, gone when done. */
    class Progress(c: Context, title: String, name: String, private val total: Long) {
        private val nm = c.getSystemService(NotificationManager::class.java)
        private val id = nextId()
        private var last = 0L
        private val big = total > 2_000_000
        private val b = Notification.Builder(c, "transfer")
            .setSmallIcon(R.drawable.ic_stat_islet)
            .setContentTitle(title)
            .setContentText(name)
            .setOngoing(true)
            .setOnlyAlertOnce(true)

        init {
            if (big) show(0)
        }

        fun update(done: Long) {
            if (!big) return
            val now = android.os.SystemClock.uptimeMillis()
            if (now - last < 200) return
            last = now
            show(done)
        }

        private fun show(done: Long) {
            val pct = (done * 100 / total).toInt().coerceIn(0, 100)
            runCatching { nm.notify(id, b.setProgress(100, pct, false).setSubText("$pct%").build()) }
        }

        fun done() {
            runCatching { nm.cancel(id) }
        }
    }

    private fun open(c: Context) =
        PendingIntent.getActivity(c, 0, Intent(c, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    /** The ongoing notification of the link service. */
    fun link(c: Context): Notification {
        val title = when (Link.state) {
            Link.State.Connected -> "Connected to ${Link.pcName}"
            Link.State.Searching -> "Looking for ${Link.pcName}…"
            Link.State.Pairing -> "Pairing with your PC…"
            Link.State.Unpaired -> "Not paired"
        }
        val sendClip = PendingIntent.getActivity(
            c,
            1,
            Intent(c, ClipboardActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(c, "link")
            .setSmallIcon(R.drawable.ic_stat_islet)
            .setContentTitle(title)
            .setContentText("Clipboard and files with your PC")
            .setOngoing(true)
            .setContentIntent(open(c))
            .also {
                if (Link.state == Link.State.Connected) {
                    it.addAction(Notification.Action.Builder(Icon.createWithResource(c, R.drawable.ic_stat_islet), "Send clipboard", sendClip).build())
                }
            }
            .build()
    }

    fun event(c: Context, title: String, text: String, tap: PendingIntent? = null, picture: android.graphics.Bitmap? = null) {
        val n = Notification.Builder(c, "events")
            .setSmallIcon(R.drawable.ic_stat_islet)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(
                if (picture != null) Notification.BigPictureStyle().bigPicture(picture).setSummaryText(text)
                else Notification.BigTextStyle().bigText(text),
            )
            .also { if (picture != null) it.setLargeIcon(picture) }
            .setAutoCancel(true)
            .setContentIntent(tap ?: open(c))
            .build()
        runCatching { c.getSystemService(NotificationManager::class.java).notify(nextId(), n) }
    }

    /** A received file: tap to open; photos show a preview right in the notification. */
    fun file(c: Context, name: String, uri: Uri) {
        val mime = Downloads.mime(name)
        val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, mime)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        val preview = if (mime.startsWith("image/")) {
            runCatching { c.contentResolver.loadThumbnail(uri, android.util.Size(640, 640), null) }.getOrNull()
        } else {
            null
        }
        event(c, "Received from ${Link.pcName}", "$name · in Downloads/Perch", PendingIntent.getActivity(c, nextId(), view, PendingIntent.FLAG_IMMUTABLE), preview)
    }
}
