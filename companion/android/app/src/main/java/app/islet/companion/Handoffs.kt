package app.islet.companion

import android.app.Activity
import android.app.Notification
import android.app.PendingIntent
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import android.widget.Toast

/** Turns content URIs into streams while we still hold the permission to read them. */
fun Activity.outgoing(uris: List<Uri>): List<Link.Outgoing> = uris.mapNotNull { uri ->
    runCatching {
        var name = "file"
        var size = -1L
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use {
            if (it.moveToFirst()) {
                name = it.getString(0) ?: name
                size = if (it.isNull(1)) -1 else it.getLong(1)
            }
        }
        val stream = contentResolver.openInputStream(uri) ?: return@runCatching null
        if (size < 0) size = contentResolver.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: -1
        if (size < 0) return@runCatching null.also { stream.close() }
        Link.Outgoing(name, size, stream)
    }.onFailure { android.util.Log.i("Islet", "can't read a shared file: ${it.javaClass.simpleName}") }.getOrNull()
}

/** "Share → Send to PC": text and links land on the PC clipboard, files on Islet's shelf. */
class ShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        LinkService.start(this)
        val uris: List<Uri> = when (intent.action) {
            Intent.ACTION_SEND -> listOfNotNull(stream(intent))
            Intent.ACTION_SEND_MULTIPLE -> streams(intent)
            else -> emptyList()
        }
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        android.util.Log.i("Islet", "share: ${uris.size} files, text=${text != null}, ${Link.state}")
        when {
            Link.state != Link.State.Connected -> toast("Not connected to your PC")
            uris.isNotEmpty() -> {
                val items = outgoing(uris)
                if (items.isEmpty()) {
                    toast("Couldn't open that file")
                } else {
                    Link.sendFiles(items)
                    toast(if (items.size == 1) "Sending to ${Link.pcName}…" else "Sending ${items.size} files to ${Link.pcName}…")
                }
            }
            !text.isNullOrBlank() -> toast(if (Link.sendText(text)) "Sent to ${Link.pcName}" else "Not connected to your PC")
        }
        finish()
    }

    private fun stream(i: Intent): Uri? =
        if (Build.VERSION.SDK_INT >= 33) i.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        else @Suppress("DEPRECATION") i.getParcelableExtra(Intent.EXTRA_STREAM)

    private fun streams(i: Intent): List<Uri> =
        if (Build.VERSION.SDK_INT >= 33) i.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
        else @Suppress("DEPRECATION") i.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
}

/**
 * Sends this phone's clipboard. Android lets only the app in front read the clipboard, so this
 * invisible activity comes forward for a moment (from the notification or the quick tile).
 */
class ClipboardActivity : Activity() {
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus || isFinishing) return
        val text = getSystemService(ClipboardManager::class.java).primaryClip
            ?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)?.toString()
        val auto = intent.getBooleanExtra("auto", false)
        if (auto) {
            // Always-on mode: silent, the PC's clipboard just has it.
            if (!text.isNullOrEmpty()) Link.sendClipboard(text, auto = true)
        } else {
            toast(
                when {
                    text.isNullOrEmpty() -> "The clipboard is empty"
                    Link.sendClipboard(text) -> "Clipboard sent to ${Link.pcName}"
                    else -> "Not connected to your PC"
                },
            )
        }
        finish()
        @Suppress("DEPRECATION")
        overridePendingTransition(0, 0)
    }
}

/** Quick Settings tile: one tap sends the clipboard to the PC. */
class ClipTile : TileService() {
    override fun onStartListening() {
        qsTile?.apply {
            state = if (Link.state == Link.State.Connected) Tile.STATE_INACTIVE else Tile.STATE_UNAVAILABLE
            updateTile()
        }
    }

    override fun onClick() {
        val i = Intent(this, ClipboardActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (Build.VERSION.SDK_INT >= 34) {
            startActivityAndCollapse(PendingIntent.getActivity(this, 0, i, PendingIntent.FLAG_IMMUTABLE))
        } else {
            @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
            startActivityAndCollapse(i)
        }
    }
}

/** Shows this phone's notifications in the PC's notch (after the user allows it in Settings). */
class NotifListener : NotificationListenerService() {
    private var last = ""

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (!Prefs.notifications(this) || sbn.packageName == packageName || sbn.isOngoing) return
        val n = sbn.notification
        if (n.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        val ex = n.extras
        val title = ex.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty()
        val text = (ex.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: ex.getCharSequence(Notification.EXTRA_TEXT))?.toString().orEmpty()
        if (title.isBlank() && text.isBlank()) return
        val key = "${sbn.key}|$title|$text"
        if (key == last) return // the same notification updated without a change
        last = key
        val appInfo = if (Build.VERSION.SDK_INT >= 33) ex.getParcelable("android.appInfo", android.content.pm.ApplicationInfo::class.java)
            else @Suppress("DEPRECATION") ex.getParcelable("android.appInfo")
        val app = appInfo?.let { packageManager.getApplicationLabel(it).toString() } ?: sbn.packageName
        Link.sendNotification(sbn.key, app, title, text)
    }
}

fun Activity.toast(text: String) = Toast.makeText(this, text, Toast.LENGTH_SHORT).show()
