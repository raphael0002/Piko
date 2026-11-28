package app.islet.companion

import android.app.NotificationManager
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network

/** Keeps the link to the PC alive while paired (a foreground service, as Android requires). */
class LinkService : Service() {
    private val watcher: () -> Unit = {
        runCatching { getSystemService(NotificationManager::class.java).notify(Notify.LINK_ID, Notify.link(this)) }
    }
    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = Link.kick()
    }

    override fun onCreate() {
        super.onCreate()
        Notify.channels(this)
        startForeground(Notify.LINK_ID, Notify.link(this), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        Link.watch(watcher)
        Link.start(this)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(network)
        watchers()
    }

    /** Start or stop the screenshot and clipboard watchers to match Settings and permissions. */
    private fun watchers() {
        if (Prefs.screenshots(this)) Screenshots.start(this) else Screenshots.stop(this)
        // Always-on clipboard starts from the app (Android 13+ asks "allow access to device
        // logs?" only while the app is on screen); here it is only stopped when switched off.
        if (!Prefs.autoClip(this)) AutoClip.stop(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        Link.kick()
        watchers()
        return START_STICKY
    }

    override fun onDestroy() {
        Screenshots.stop(this)
        AutoClip.stop(this)
        runCatching { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network) }
        Link.unwatch(watcher)
        Link.stop()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?) = null

    companion object {
        fun start(c: Context) {
            if (Prefs.pc(c) != null) c.startForegroundService(Intent(c, LinkService::class.java))
        }

        fun stop(c: Context) = c.stopService(Intent(c, LinkService::class.java))
    }
}

/** Reconnect after a reboot or an app update. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = LinkService.start(context)
}
