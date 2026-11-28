package app.islet.companion

import android.content.Context
import java.net.URLDecoder
import java.security.SecureRandom

/** The paired PC. `hosts` are addresses to try, most recent first. */
data class Pc(
    val hosts: List<String>,
    val port: Int,
    val fingerprint: String,
    val name: String,
    val paired: Boolean,
    val token: String,
)

/** What the PC's QR code carries: `i1_<ip>-<ip>…_<port>_<sha256>_<token>`, alone or in a Play Store link. */
data class PairCode(val hosts: List<String>, val port: Int, val fingerprint: String, val token: String) {
    companion object {
        private val shape = Regex("""^i1_([0-9A-Fa-f.:-]+)_(\d{1,5})_([0-9a-f]{64})_([0-9a-f]{32})$""")

        fun parse(raw: String): PairCode? {
            val ref = Regex("""referrer=([^&\s]+)""").find(raw)?.groupValues?.get(1)
                ?.let { URLDecoder.decode(it, "UTF-8") } ?: raw
            val m = shape.find(ref.trim()) ?: return null
            val port = m.groupValues[2].toInt()
            if (port !in 1..65535) return null
            val hosts = m.groupValues[1].split('-').filter { it.isNotBlank() }.take(4)
            if (hosts.isEmpty()) return null
            return PairCode(hosts, port, m.groupValues[3], m.groupValues[4])
        }
    }
}

object Prefs {
    private fun p(c: Context) = c.getSharedPreferences("islet", Context.MODE_PRIVATE)

    /** 32 random hex digits: what KDE Connect protocol v8 expects of a device id. */
    fun deviceId(c: Context): String =
        p(c).getString("id", null) ?: buildString {
            val r = SecureRandom()
            repeat(16) { append("%02x".format(r.nextInt(256))) }
        }.also { p(c).edit().putString("id", it).apply() }

    fun pc(c: Context): Pc? {
        val s = p(c)
        val fp = s.getString("fp", null) ?: return null
        return Pc(
            hosts = s.getString("hosts", "").orEmpty().split(',').filter { it.isNotBlank() },
            port = s.getInt("port", 1716),
            fingerprint = fp,
            name = s.getString("name", null) ?: "your PC",
            paired = s.getBoolean("paired", false),
            token = s.getString("token", "").orEmpty(),
        )
    }

    fun startPairing(c: Context, code: PairCode) {
        p(c).edit()
            .putString("hosts", code.hosts.joinToString(","))
            .putInt("port", code.port)
            .putString("fp", code.fingerprint)
            .putString("token", code.token)
            .putBoolean("paired", false)
            .remove("name")
            .putLong("clipseen", System.currentTimeMillis()) // what's on the clipboard now stays here
            .apply()
    }

    fun setPaired(c: Context) = p(c).edit().putBoolean("paired", true).remove("token").apply()

    fun setName(c: Context, name: String) = p(c).edit().putString("name", name).apply()

    /** Remember where the PC answered, so the next connection tries there first. */
    fun rememberHost(c: Context, host: String) {
        val old = pc(c)?.hosts.orEmpty()
        val hosts = (listOf(host) + old.filter { it != host }).take(4)
        p(c).edit().putString("hosts", hosts.joinToString(",")).apply()
    }

    fun forget(c: Context) =
        p(c).edit().remove("hosts").remove("port").remove("fp").remove("token").remove("paired").remove("name").apply()

    fun notifications(c: Context) = p(c).getBoolean("notifs", true)

    fun setNotifications(c: Context, on: Boolean) = p(c).edit().putBoolean("notifs", on).apply()

    /** Send this phone's new screenshots to the PC. */
    fun screenshots(c: Context) = p(c).getBoolean("screens", true)

    fun setScreenshots(c: Context, on: Boolean) = p(c).edit().putBoolean("screens", on).apply()

    /**
     * When the clipboard was last in sync with the PC, in the clipboard's own time base
     * ([android.content.ClipDescription.getTimestamp]). Copies at or before it never go out again,
     * so opening Islet can't push an old phone clipboard over newer PC text.
     */
    fun clipSeen(c: Context) = p(c).getLong("clipseen", 0L)

    fun setClipSeen(c: Context, t: Long) = p(c).edit().putLong("clipseen", t).apply()

    /** Send copies from this phone to the PC automatically. */
    fun autoClip(c: Context) = p(c).getBoolean("autoclip", true)

    fun setAutoClip(c: Context, on: Boolean) = p(c).edit().putBoolean("autoclip", on).apply()

    /** The install referrer is read once, on the first launch after installing. */
    fun referrerChecked(c: Context): Boolean = p(c).getBoolean("referrer", false).also {
        if (!it) p(c).edit().putBoolean("referrer", true).apply()
    }
}
