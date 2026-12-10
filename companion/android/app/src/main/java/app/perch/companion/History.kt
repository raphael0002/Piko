package app.perch.companion

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import android.os.Handler
import android.os.Looper
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors

/** One thing that went between the phone and the PC. */
data class Item(
    val id: Long,
    val kind: Kind,
    val incoming: Boolean, // from the PC
    val text: String, // clipboard text, or the file name
    val uri: String?, // where a received file was saved
    val size: Long,
    val at: Long,
) {
    enum class Kind { Clip, File, Screenshot }
}

/**
 * Everything sent and received, kept on the phone (SQLite, framework only: no extra library).
 * Capped at the newest 500 items; writes happen off the main thread.
 */
object History {
    private const val MAX = 500
    private val io = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    private val watchers = CopyOnWriteArrayList<() -> Unit>()
    @Volatile private var db: Db? = null

    private class Db(c: Context) : SQLiteOpenHelper(c, "history.db", null, 1) {
        override fun onCreate(d: SQLiteDatabase) {
            d.execSQL(
                "CREATE TABLE items(id INTEGER PRIMARY KEY AUTOINCREMENT, kind INTEGER NOT NULL, incoming INTEGER NOT NULL, " +
                    "text TEXT NOT NULL, uri TEXT, size INTEGER NOT NULL DEFAULT 0, at INTEGER NOT NULL)",
            )
            d.execSQL("CREATE INDEX items_at ON items(at)")
        }

        override fun onUpgrade(d: SQLiteDatabase, old: Int, new: Int) {}
    }

    private fun db(c: Context) = db ?: synchronized(this) { db ?: Db(c.applicationContext).also { db = it } }

    fun watch(f: () -> Unit) = watchers.add(f)

    fun unwatch(f: () -> Unit) = watchers.remove(f)

    private fun changed() = main.post { watchers.forEach { it() } }

    fun add(c: Context, kind: Item.Kind, incoming: Boolean, text: String, uri: String? = null, size: Long = 0) {
        val d = db(c)
        io.execute {
            runCatching {
                val w = d.writableDatabase
                // The same clip twice in a row (the PC re-sending it) is one entry.
                if (kind == Item.Kind.Clip) {
                    w.rawQuery("SELECT text FROM items WHERE kind = 0 ORDER BY id DESC LIMIT 1", null).use {
                        if (it.moveToFirst() && it.getString(0) == text) return@runCatching
                    }
                }
                w.insert(
                    "items",
                    null,
                    ContentValues().apply {
                        put("kind", kind.ordinal)
                        put("incoming", if (incoming) 1 else 0)
                        put("text", text.take(20_000))
                        put("uri", uri)
                        put("size", size)
                        put("at", System.currentTimeMillis())
                    },
                )
                w.execSQL("DELETE FROM items WHERE id NOT IN (SELECT id FROM items ORDER BY id DESC LIMIT $MAX)")
            }
            changed()
        }
    }

    /** Newest first; `query` filters by text or file name. Call off the main thread for big lists. */
    fun list(c: Context, query: String = "", limit: Int = MAX): List<Item> = runCatching {
        val q = "%${query.replace("%", "\\%").replace("_", "\\_")}%"
        db(c).readableDatabase.rawQuery(
            "SELECT id, kind, incoming, text, uri, size, at FROM items WHERE text LIKE ? ESCAPE '\\' ORDER BY id DESC LIMIT $limit",
            arrayOf(q),
        ).use { cur ->
            buildList {
                while (cur.moveToNext()) {
                    add(
                        Item(
                            cur.getLong(0),
                            Item.Kind.entries[cur.getInt(1).coerceIn(0, 2)],
                            cur.getInt(2) == 1,
                            cur.getString(3),
                            cur.getString(4),
                            cur.getLong(5),
                            cur.getLong(6),
                        ),
                    )
                }
            }
        }
    }.getOrDefault(emptyList())

    fun delete(c: Context, id: Long) {
        val d = db(c)
        io.execute {
            runCatching { d.writableDatabase.delete("items", "id = ?", arrayOf(id.toString())) }
            changed()
        }
    }

    fun clear(c: Context) {
        val d = db(c)
        io.execute {
            runCatching { d.writableDatabase.delete("items", null, null) }
            changed()
        }
    }
}
