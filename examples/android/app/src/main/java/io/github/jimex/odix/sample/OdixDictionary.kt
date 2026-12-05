package io.github.jimex.odix.sample

import cn.jimex.dict.engine.odix.OdixNative
import org.json.JSONObject
import java.io.Closeable
import java.io.File
import java.io.InputStream
import java.util.Locale
import java.util.zip.ZipEntry
import java.util.zip.ZipFile

/** One entry in a result list. */
data class Hit(val headword: String, val id: Int)

/**
 * An open `.odix` file and its resource ZIP: a thin Kotlin layer over [OdixNative].
 *
 * Entries link to other entries as `entry://<headword>` and to resources as `res://<path>`
 * (older dictionaries and their scripts may still use `sound://`, which means the same).
 * Resources live in the ZIPs META names, normally `<name>.res.zip` beside the `.odix` file.
 */
class OdixDictionary(val file: File) : Closeable {
    private val handle: Long = OdixNative.open(file.path)

    val meta = JSONObject(OdixNative.metaJson(handle))
    val title: String = meta.optString("title").ifBlank { file.nameWithoutExtension }
    val entryCount: Int = OdixNative.entryCount(handle)
    val hasFullText: Boolean = meta.has("fts") && !meta.isNull("fts")

    private val zips = ArrayList<ZipFile>()
    private val members = HashMap<String, Pair<ZipFile, ZipEntry>>()

    init {
        // Reads the sections a lookup touches in the background, so the first lookup is quick.
        OdixNative.prefetch(handle)
        val dir = file.parentFile
        val names = meta.optJSONArray("resources")?.let { a -> List(a.length()) { a.getString(it) } }.orEmpty()
        val files = names.map { File(dir, it) }.filter { it.isFile }
            .ifEmpty { listOf(".res.zip", ".zip").map { File(dir, file.nameWithoutExtension + it) }.filter { it.isFile }.take(1) }
        for (f in files) {
            val zip = ZipFile(f)
            zips.add(zip)
            for (e in zip.entries()) {
                if (!e.isDirectory) members.putIfAbsent(e.name.lowercase(Locale.ROOT), zip to e)
            }
        }
    }

    /** Headwords starting with [query], in key order. [limit] counts keys. */
    fun match(query: String, limit: Int = 200): List<Hit> =
        rows(OdixNative.matchKeyword(handle, query, limit, false)).map { Hit(it[0], it[1].toInt()) }

    /** The first [count] entries, in headword order, for an empty query. */
    fun firstEntries(count: Int): List<Hit> {
        val n = minOf(count, entryCount)
        return OdixNative.headwords(handle, 0, n).split(OdixNative.ROW).take(n)
            .mapIndexed { i, hw -> Hit(hw, i) }
    }

    /** Full-text search: best matches first. */
    fun fullText(query: String, limit: Int = 100): List<Hit> =
        OdixNative.search(handle, query, limit).map { Hit(OdixNative.headword(handle, it), it) }

    /** Entries whose key is [word] after the dictionary's key rules (case, ignored characters, variants). */
    fun lookup(word: String): IntArray = OdixNative.lookup(handle, word)

    /** A whole page for the entries: the dictionary's shared head, then each entry. */
    fun html(ids: IntArray): String = OdixNative.entriesHtml(handle, ids)

    /** A resource by its path in a `res://` link, matched without regard to case. */
    fun resource(path: String): InputStream? {
        var k = path.replace('\\', '/').trimStart('/')
        if (k.startsWith("./")) k = k.substring(2)
        val (zip, entry) = members[k.lowercase(Locale.ROOT)] ?: return null
        return zip.getInputStream(entry)
    }

    override fun close() {
        zips.forEach { it.close() }
        OdixNative.close(handle)
    }

    private fun rows(s: String): List<List<String>> =
        s.split(OdixNative.ROW).filter { it.isNotEmpty() }.map { it.split(OdixNative.FIELD) }
}
