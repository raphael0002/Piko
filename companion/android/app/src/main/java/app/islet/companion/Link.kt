package app.islet.companion

import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.InputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import javax.net.ssl.SSLSocket
import kotlin.concurrent.thread

/**
 * The link to Islet on the PC, in the KDE Connect protocol (v8) that Islet speaks:
 * - The phone connects to the PC's TCP port (from the QR, then the last address that worked),
 *   says who it is in the clear, and then is the TLS *server* (the roles are flipped in this
 *   protocol). If the PC moved, the phone broadcasts its identity on UDP 1716 and Islet dials
 *   back; then the phone is the TLS client.
 * - Both ends present certificates; the phone only talks to the PC whose fingerprint was in
 *   the QR, and Islet only to phones it paired with.
 * - One JSON packet per line. Files go over a second TLS connection.
 */
object Link {
    private const val TAG = "Islet"

    enum class State { Unpaired, Pairing, Searching, Connected }

    @Volatile var state = State.Unpaired
        private set

    private val watchers = CopyOnWriteArrayList<() -> Unit>()
    private val main = Handler(Looper.getMainLooper())
    private val files = Executors.newSingleThreadExecutor()
    private val writer = Executors.newSingleThreadExecutor()
    private lateinit var app: Context
    @Volatile private var running = false
    @Volatile private var session: SSLSocket? = null
    private val wake = Object()
    private var server: ServerSocket? = null

    fun watch(f: () -> Unit) = watchers.add(f)

    fun unwatch(f: () -> Unit) = watchers.remove(f)

    val pcName: String get() = if (::app.isInitialized) Prefs.pc(app)?.name ?: "your PC" else "your PC"

    fun start(c: Context) {
        app = c.applicationContext
        if (running) return kick()
        running = true
        server = (1716..1764).firstNotNullOfOrNull { runCatching { ServerSocket(it) }.getOrNull() }
        thread(name = "islet-listen", isDaemon = true) { listen() }
        thread(name = "islet-link", isDaemon = true) { loop() }
    }

    fun stop() {
        running = false
        runCatching { server?.close() }
        runCatching { session?.close() }
        kick()
    }

    /** Try to (re)connect now, e.g. after the network changed or a new pairing. */
    fun kick() = synchronized(wake) { wake.notifyAll() }

    private fun set(s: State) {
        if (state == s) return
        Log.i(TAG, "state $s")
        state = s
        main.post { watchers.forEach { it() } }
    }

    private fun refresh() = main.post { watchers.forEach { it() } }

    // ---------------- connecting ----------------

    private fun loop() {
        var wait = 1_000L
        while (running) {
            val pc = Prefs.pc(app)
            if (pc == null) {
                set(State.Unpaired)
            } else if (session == null) {
                set(if (pc.paired) State.Searching else State.Pairing)
                for (host in pc.hosts) {
                    if (!running || session != null) break
                    if (runCatching { dial(host, pc) }.getOrDefault(false)) wait = 1_000L
                }
                if (running && session == null) runCatching { announce() } // moved? let Islet dial us
            }
            synchronized(wake) { wake.wait(wait) }
            wait = (wait * 2).coerceAtMost(15_000L)
        }
    }

    /** Connect to the PC; returns after the session ends (true if one was established). */
    private fun dial(host: String, pc: Pc): Boolean {
        val raw = Socket()
        raw.connect(InetSocketAddress(host, pc.port), 4_000)
        raw.tcpNoDelay = true
        raw.getOutputStream().write(identity().toByteArray())
        val ssl = Identity.tls(app, pc.fingerprint).socketFactory.createSocket(raw, host, pc.port, true) as SSLSocket
        ssl.useClientMode = false
        ssl.needClientAuth = true
        ssl.soTimeout = 10_000
        ssl.startHandshake()
        run(ssl, host)
        return true
    }

    /** Islet heard our broadcast and dialled us: read its identity, then be the TLS client. */
    private fun listen() {
        val srv = server ?: return
        while (running) {
            val raw = runCatching { srv.accept() }.getOrNull() ?: continue
            thread(isDaemon = true) {
                runCatching {
                    val pc = Prefs.pc(app)
                    if (pc == null || session != null) return@runCatching raw.close()
                    raw.soTimeout = 5_000
                    val line = readLine(raw.getInputStream())
                    if (JSONObject(line).optString("type") != "kdeconnect.identity") return@runCatching raw.close()
                    val host = raw.inetAddress.hostAddress ?: return@runCatching raw.close()
                    val ssl = Identity.tls(app, pc.fingerprint).socketFactory.createSocket(raw, host, raw.port, true) as SSLSocket
                    ssl.useClientMode = true
                    ssl.startHandshake()
                    run(ssl, host)
                }.onFailure { runCatching { raw.close() } }
            }
        }
    }

    /** The plaintext identity line, byte by byte so nothing of the TLS that follows is eaten. */
    private fun readLine(input: InputStream): String {
        val out = StringBuilder()
        while (out.length < 16_384) {
            val b = input.read()
            if (b < 0) error("closed")
            if (b == '\n'.code) return out.toString()
            out.append(b.toChar())
        }
        error("too long")
    }

    private fun run(ssl: SSLSocket, host: String) {
        synchronized(this) {
            if (session != null) return ssl.close()
            session = ssl
        }
        try {
            ssl.soTimeout = 0
            Prefs.rememberHost(app, host)
            send(identity()) // v8: identity again, inside TLS
            val pc = Prefs.pc(app)
            if (pc?.paired == true) {
                set(State.Connected)
            } else {
                send(packet("kdeconnect.pair", JSONObject().put("pair", true).put("timestamp", System.currentTimeMillis() / 1000).put("islet", pc?.token.orEmpty())))
            }
            // Something to write now and then, so a vanished PC is noticed (Islet ignores it).
            thread(isDaemon = true) {
                while (session === ssl) {
                    Thread.sleep(45_000)
                    if (session === ssl) send(packet("islet.keepalive", JSONObject()))
                }
            }
            val reader = ssl.inputStream.bufferedReader(Charsets.UTF_8)
            while (running) {
                val line = reader.readLine() ?: break
                runCatching { handle(JSONObject(line), host) }
            }
        } finally {
            synchronized(this) { if (session === ssl) session = null }
            runCatching { ssl.close() }
            Prefs.pc(app)?.let { set(if (it.paired) State.Searching else State.Pairing) }
            kick()
        }
    }

    private fun announce() {
        val bytes = identity().toByteArray()
        DatagramSocket().use {
            it.broadcast = true
            it.send(DatagramPacket(bytes, bytes.size, InetAddress.getByName("255.255.255.255"), 1716))
        }
    }

    // ---------------- packets ----------------

    private fun packet(type: String, body: JSONObject, extra: (JSONObject) -> Unit = {}): String =
        JSONObject().put("id", System.currentTimeMillis()).put("type", type).put("body", body).also(extra).toString() + "\n"

    private fun identity(): String {
        val name = Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL
        return packet(
            "kdeconnect.identity",
            JSONObject()
                .put("deviceId", Prefs.deviceId(app))
                .put("deviceName", name)
                .put("deviceType", "phone")
                .put("protocolVersion", 8)
                .put("incomingCapabilities", JSONArray(listOf("kdeconnect.clipboard", "kdeconnect.share.request", "kdeconnect.ping")))
                .put("outgoingCapabilities", JSONArray(listOf("kdeconnect.clipboard", "kdeconnect.share.request", "kdeconnect.notification", "kdeconnect.ping")))
                .put("tcpPort", server?.localPort ?: 1716),
        )
    }

    /** Queue a packet. Writes happen on one background thread: Android forbids network I/O on
     *  the main thread (buttons call this), and one writer keeps packets in order. */
    private fun send(line: String): Boolean {
        val s = session ?: return false
        writer.execute {
            Log.i(TAG, "-> " + line.substringAfter("\"type\":\"").substringBefore('"'))
            runCatching {
                s.outputStream.write(line.toByteArray())
                s.outputStream.flush()
            }.onFailure {
                Log.i(TAG, "write failed: ${it.javaClass.simpleName}")
                runCatching { s.close() }
            }
        }
        return true
    }

    private fun handle(v: JSONObject, host: String) {
        val body = v.optJSONObject("body") ?: JSONObject()
        Log.i(TAG, "<- ${v.optString("type")}") // types only, never contents
        when (v.optString("type")) {
            "kdeconnect.identity" -> body.optString("deviceName").takeIf { it.isNotBlank() }?.let {
                Prefs.setName(app, it.take(40))
                refresh()
            }
            "kdeconnect.pair" -> if (body.optBoolean("pair")) {
                Prefs.setPaired(app)
                set(State.Connected)
                Notify.event(app, "Paired with $pcName", "Copy on the PC and it's here. Share anything to \"Send to PC\".")
            } else {
                Prefs.forget(app)
                set(State.Unpaired)
                runCatching { session?.close() }
            }
            // Quiet, like Universal Clipboard: it's just there when you paste. Logged in History.
            "kdeconnect.clipboard" -> body.optString("content").takeIf { it.isNotEmpty() }?.let {
                lastClip = it
                Clip.set(app, it)
                History.add(app, Item.Kind.Clip, true, it)
            }
            "kdeconnect.ping" -> Notify.event(app, "Ping", "from $pcName")
            "kdeconnect.share.request" -> {
                val text = body.optString("text").ifEmpty { body.optString("url") }
                if (text.isNotEmpty()) {
                    lastClip = text
                    Clip.set(app, text)
                    History.add(app, Item.Kind.Clip, true, text)
                    Notify.event(app, "Copied from $pcName", text)
                } else {
                    val port = v.optJSONObject("payloadTransferInfo")?.optInt("port") ?: return
                    val name = body.optString("filename").ifBlank { "file" }
                    val size = v.optLong("payloadSize")
                    files.execute { runCatching { receive(host, port, name, size) }.onFailure { Notify.event(app, "Couldn't receive $name", it.message ?: "") } }
                }
            }
        }
    }

    /** A file from the PC: Islet listens, we connect as the TLS client. Saved to Downloads/Islet. */
    private fun receive(host: String, port: Int, name: String, size: Long) {
        val pc = Prefs.pc(app) ?: return
        val raw = Socket()
        raw.connect(InetSocketAddress(host, port), 8_000)
        val ssl = Identity.tls(app, pc.fingerprint).socketFactory.createSocket(raw, host, port, true) as SSLSocket
        ssl.useClientMode = true
        ssl.soTimeout = 30_000
        ssl.use {
            it.startHandshake()
            val uri = Downloads.create(app, name)
            val progress = Notify.Progress(app, "From $pcName", name, size)
            val ok = runCatching {
                app.contentResolver.openOutputStream(uri)!!.use { out ->
                    val buf = ByteArray(256 * 1024)
                    var left = size
                    while (left > 0) {
                        val n = it.inputStream.read(buf, 0, minOf(buf.size.toLong(), left).toInt())
                        if (n < 0) error("cut off")
                        out.write(buf, 0, n)
                        left -= n
                        progress.update(size - left)
                    }
                }
            }.isSuccess
            progress.done()
            if (!ok) {
                Downloads.discard(app, uri)
                error("the transfer was cut off")
            }
            Downloads.publish(app, uri)
            History.add(app, Item.Kind.File, true, name, uri.toString(), size)
            Notify.file(app, name, uri)
        }
    }

    // ---------------- what the app can do ----------------

    /** The clipboard text last seen from either side: never bounced back, never sent twice. */
    @Volatile var lastClip: String? = null

    /** Send this phone's clipboard. `auto` (copied while Islet was watching): skip what the PC already has. */
    fun sendClipboard(text: String, auto: Boolean = false): Boolean {
        if (auto && text == lastClip) return true
        if (state != State.Connected) return false
        lastClip = text
        History.add(app, Item.Kind.Clip, false, text)
        return send(packet("kdeconnect.clipboard", JSONObject().put("content", text)))
    }

    fun sendText(text: String): Boolean {
        if (state != State.Connected) return false
        History.add(app, Item.Kind.Clip, false, text)
        return send(packet("kdeconnect.share.request", JSONObject().put("text", text)))
    }

    fun sendNotification(key: String, app: String, title: String, text: String) =
        state == State.Connected && send(
            packet(
                "kdeconnect.notification",
                JSONObject().put("id", key).put("appName", app).put("title", title).put("text", text).put("isClearable", true),
            ),
        )

    class Outgoing(val name: String, val size: Long, val stream: InputStream, val kind: Item.Kind = Item.Kind.File)

    /**
     * Send files; Islet connects to us for each and we are the TLS server. Up to three go at
     * once (LocalSend does the same): small files no longer queue behind a big one.
     */
    fun sendFiles(items: List<Outgoing>, quiet: Boolean = false) {
        if (state != State.Connected) {
            items.forEach { runCatching { it.stream.close() } }
            if (!quiet) Notify.event(app, "Not connected", "Open Perch on the PC, on the same Wi-Fi")
            return
        }
        files.execute {
            val sent = java.util.concurrent.atomic.AtomicInteger()
            val pool = Executors.newFixedThreadPool(minOf(3, items.size.coerceAtLeast(1)))
            for (f in items) {
                pool.execute {
                    runCatching { upload(f) }
                        .onSuccess {
                            sent.incrementAndGet()
                            History.add(app, f.kind, false, f.name, null, f.size)
                        }
                        .onFailure { Notify.event(app, "Couldn't send ${f.name}", it.message ?: "") }
                    runCatching { f.stream.close() }
                }
            }
            pool.shutdown()
            pool.awaitTermination(1, java.util.concurrent.TimeUnit.HOURS)
            val n = sent.get()
            if (n > 0 && !quiet) Notify.event(app, "Sent to $pcName", if (n == 1) items.first().name else "$n files")
        }
    }

    private fun upload(f: Outgoing) {
        val pc = Prefs.pc(app) ?: error("not paired")
        ServerSocket(0).use { srv ->
            srv.soTimeout = 30_000
            val ok = send(
                packet("kdeconnect.share.request", JSONObject().put("filename", f.name)) {
                    it.put("payloadSize", f.size).put("payloadTransferInfo", JSONObject().put("port", srv.localPort))
                },
            )
            if (!ok) error("not connected")
            val raw = srv.accept()
            val ssl = Identity.tls(app, pc.fingerprint).socketFactory.createSocket(raw, raw.inetAddress.hostAddress, raw.port, true) as SSLSocket
            ssl.useClientMode = false
            ssl.needClientAuth = true
            ssl.use {
                it.startHandshake()
                val progress = Notify.Progress(app, "To $pcName", f.name, f.size)
                try {
                    val buf = ByteArray(256 * 1024)
                    var done = 0L
                    while (true) {
                        val n = f.stream.read(buf)
                        if (n < 0) break
                        it.outputStream.write(buf, 0, n)
                        done += n
                        progress.update(done)
                    }
                    it.outputStream.flush()
                } finally {
                    progress.done()
                }
            }
        }
    }

    /** Unpair: tell the PC, forget it here. */
    fun forget() {
        send(packet("kdeconnect.pair", JSONObject().put("pair", false)))
        Prefs.forget(app)
        runCatching { session?.close() }
        set(State.Unpaired)
    }
}
