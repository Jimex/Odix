package io.github.jimex.odix.sample

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.media.MediaPlayer
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.text.Editable
import android.text.Html
import android.text.TextWatcher
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.WindowInsets
import android.view.inputmethod.EditorInfo
import android.webkit.MimeTypeMap
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.ArrayAdapter
import android.widget.CheckBox
import android.widget.EditText
import android.widget.ListView
import android.widget.TextView
import android.widget.Toast
import android.widget.Toolbar
import cn.jimex.dict.engine.odix.OdixNative
import java.io.File
import java.util.concurrent.Executors

/**
 * Look up words in one ODIX dictionary: type to list matching headwords (or full-text matches),
 * tap one to read it, follow `entry://` links, and play `res://` / `sound://` audio.
 *
 * The native reader needs a file path, so dictionaries are copied into the app's files folder:
 * the bundled demo on first run, and files picked with Open… (pick the `.odix` file and its
 * `.res.zip` together to get its pictures, styles and sounds).
 */
class MainActivity : Activity() {
    private val worker = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())

    private lateinit var query: EditText
    private lateinit var fullText: CheckBox
    private lateinit var status: TextView
    private lateinit var results: ListView
    private lateinit var entry: WebView

    /** Used on the worker thread, except by the WebView callbacks, which only read it. */
    @Volatile private var dict: OdixDictionary? = null
    private var hits: List<Hit> = emptyList()
    private var searchGeneration = 0
    private val history = ArrayList<IntArray>()
    private var player: MediaPlayer? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        query = findViewById(R.id.query)
        fullText = findViewById(R.id.fullText)
        status = findViewById(R.id.status)
        results = findViewById(R.id.results)
        entry = findViewById(R.id.entry)
        applyInsets()

        if (!OdixNative.isAvailable) {
            status.setText(R.string.no_library)
            query.isEnabled = false
            fullText.isEnabled = false
            return
        }

        query.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) = search()
        })
        query.setOnEditorActionListener { _, action, _ ->
            if (action == EditorInfo.IME_ACTION_SEARCH) lookUp(query.text.toString().trim())
            true
        }
        fullText.setOnCheckedChangeListener { _, _ -> search() }
        results.setOnItemClickListener { _, _, position, _ ->
            hits.getOrNull(position)?.let { history.clear(); show(intArrayOf(it.id)) }
        }
        setUpWebView()

        val last = getPreferences(MODE_PRIVATE).getString(PREF_LAST, null)?.let(::File)
        worker.execute {
            val file = last?.takeIf { it.isFile } ?: copyDemo()
            open(file)
        }
    }

    override fun onDestroy() {
        player?.release()
        worker.execute { dict?.close(); dict = null }
        worker.shutdown()
        super.onDestroy()
    }

    // Back leaves the entry view, one page at a time. Android 13+ uses the callback (and from
    // target SDK 36 no longer calls onBackPressed); older versions call onBackPressed.
    private val backCallback: Any? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) OnBackInvokedCallback { goBack() } else null
    private var backRegistered = false

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (entry.visibility == View.VISIBLE) goBack() else super.onBackPressed()
    }

    private fun goBack() {
        if (history.size > 1) {
            history.removeAt(history.lastIndex)
            show(history.removeAt(history.lastIndex))
        } else {
            showList()
        }
    }

    private fun showList() {
        history.clear()
        entry.visibility = View.GONE
        results.visibility = View.VISIBLE
        setBackCallback(false)
    }

    private fun setBackCallback(on: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU || on == backRegistered) return
        val cb = backCallback as OnBackInvokedCallback
        if (on) onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, cb)
        else onBackInvokedDispatcher.unregisterOnBackInvokedCallback(cb)
        backRegistered = on
    }

    // ----- menu ------------------------------------------------------------------

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menu.add(0, MENU_OPEN, 0, R.string.open)
        menu.add(0, MENU_DEMO, 1, R.string.demo)
        menu.add(0, MENU_INFO, 2, R.string.info)
        return true
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean {
        when (item.itemId) {
            MENU_OPEN -> startActivityForResult(
                Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*")
                    .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true),
                REQUEST_OPEN,
            )
            MENU_DEMO -> worker.execute { open(copyDemo()) }
            MENU_INFO -> showInfo()
            else -> return super.onOptionsItemSelected(item)
        }
        return true
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_OPEN || resultCode != RESULT_OK || data == null) return
        val uris = data.clipData?.let { c -> List(c.itemCount) { c.getItemAt(it).uri } } ?: listOfNotNull(data.data)
        status.text = getString(R.string.open)
        worker.execute {
            try {
                val copied = uris.map { copyIn(it) }
                val odix = copied.firstOrNull { it.name.endsWith(".odix", ignoreCase = true) }
                if (odix == null) post { toast("Pick an .odix file (and its .res.zip, if it has one)") }
                else open(odix)
            } catch (e: Exception) {
                post { toast(e.message ?: e.toString()) }
            }
        }
    }

    private fun showInfo() {
        val d = dict ?: return
        val m = d.meta
        val text = buildString {
            append("<p>").append(m.optString("description")).append("</p>")
            append("<p>Entries: ").append(d.entryCount).append("<br>Keys: ").append(m.optLong("key_count"))
            append("<br>Format: ").append(m.optString("format"))
            append("<br>Content: ").append(m.optString("content"))
            m.optJSONArray("languages")?.takeIf { it.length() > 0 }?.let { append("<br>Languages: ").append(it.join(", ").replace("\"", "")) }
            append("<br>Full-text index: ").append(if (d.hasFullText) "yes" else "no")
            append("<br>File: ").append(Html.escapeHtml(d.file.name)).append("</p>")
        }
        AlertDialog.Builder(this)
            .setTitle(d.title)
            .setMessage(Html.fromHtml(text, Html.FROM_HTML_MODE_COMPACT))
            .setPositiveButton(android.R.string.ok, null)
            .show()
    }

    // ----- dictionaries ----------------------------------------------------------

    /** Opens [file] in place of the current dictionary. Runs on the worker thread. */
    private fun open(file: File) {
        val opened = try {
            OdixDictionary(file)
        } catch (e: Exception) {
            post { toast(e.message ?: e.toString()) }
            return
        }
        dict?.close()
        dict = opened
        getPreferences(MODE_PRIVATE).edit().putString(PREF_LAST, file.path).apply()
        post {
            title = opened.title
            fullText.isEnabled = opened.hasFullText
            if (!opened.hasFullText) fullText.isChecked = false
            search()
        }
    }

    /** The bundled demo dictionary, copied to the files folder so the reader can open it by path. */
    private fun copyDemo(): File {
        val dir = File(filesDir, "demo").apply { mkdirs() }
        for (name in listOf("demo.odix", "demo.zip")) {
            assets.open(name).use { input -> File(dir, name).outputStream().use { input.copyTo(it) } }
        }
        return File(dir, "demo.odix")
    }

    /** Copies a picked file into the files folder under its own name. */
    private fun copyIn(uri: Uri): File {
        val name = contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        } ?: uri.lastPathSegment ?: "dictionary.odix"
        val dir = File(filesDir, "dicts").apply { mkdirs() }
        val out = File(dir, File(name).name)
        // The open dictionary maps its file: close it before overwriting.
        if (dict?.file == out || dict?.file?.nameWithoutExtension == out.nameWithoutExtension) {
            dict?.close()
            dict = null
        }
        contentResolver.openInputStream(uri)!!.use { input -> out.outputStream().use { input.copyTo(it) } }
        return out
    }

    // ----- search and display ----------------------------------------------------

    private fun search() {
        val q = query.text.toString().trim()
        val ft = fullText.isChecked
        val generation = ++searchGeneration
        showList()
        worker.execute {
            val d = dict ?: return@execute
            val t0 = System.nanoTime()
            val found = when {
                q.isEmpty() -> d.firstEntries(200)
                ft -> d.fullText(q)
                else -> d.match(q)
            }
            val ms = (System.nanoTime() - t0) / 1_000_000.0
            post {
                if (generation != searchGeneration) return@post
                hits = found
                results.adapter = ArrayAdapter(this, android.R.layout.simple_list_item_1, found.map { it.headword })
                status.text = when {
                    found.isEmpty() && ft && !d.hasFullText -> getString(R.string.no_fts)
                    found.isEmpty() && q.isNotEmpty() -> getString(R.string.no_matches)
                    else -> "%s · %d entries · %d shown · %.1f ms".format(d.title, d.entryCount, found.size, ms)
                }
            }
        }
    }

    /** Shows the entries for [word] (after the dictionary's key rules), as Enter and entry:// links do. */
    private fun lookUp(word: String) {
        if (word.isEmpty()) return
        worker.execute {
            val ids = dict?.lookup(word) ?: return@execute
            post { if (ids.isEmpty()) toast("Not found: $word") else show(ids) }
        }
    }

    private fun show(ids: IntArray) {
        worker.execute {
            val html = dict?.html(ids) ?: return@execute
            post {
                history.add(ids)
                results.visibility = View.GONE
                entry.visibility = View.VISIBLE
                setBackCallback(true)
                entry.loadDataWithBaseURL(BASE_URL, html, "text/html", "utf-8", null)
            }
        }
    }

    private fun setUpWebView() {
        entry.settings.javaScriptEnabled = true // dictionaries often ship small scripts
        entry.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                val url = request.url.toString()
                when {
                    url.startsWith("entry://") -> lookUp(linkPath(url))
                    isResource(url) && linkPath(url).substringAfterLast('.').lowercase() in AUDIO -> play(linkPath(url))
                    url.startsWith("http://") || url.startsWith("https://") ->
                        runCatching { startActivity(Intent(Intent.ACTION_VIEW, request.url)) }
                }
                return true
            }

            // Pictures, styles and fonts: `res://` links, and relative links resolved against BASE_URL.
            override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
                val url = request.url.toString()
                val path = when {
                    isResource(url) -> linkPath(url)
                    url.startsWith(BASE_URL) -> Uri.decode(url.removePrefix(BASE_URL).substringBefore('?'))
                    else -> return null
                }
                val stream = dict?.resource(path)
                    ?: return WebResourceResponse("text/plain", "utf-8", 404, "Not Found", emptyMap(), null)
                return WebResourceResponse(mimeType(path), null, stream)
            }
        }
    }

    /** Plays an audio resource: copied to the cache folder, since MediaPlayer can't read a ZIP member. */
    private fun play(path: String) {
        worker.execute {
            val input = dict?.resource(path) ?: return@execute post { toast("No resource: $path") }
            val tmp = File(cacheDir, "sound." + path.substringAfterLast('.', "bin"))
            input.use { i -> tmp.outputStream().use { i.copyTo(it) } }
            post {
                player?.release()
                player = MediaPlayer().apply {
                    setDataSource(tmp.path)
                    setOnPreparedListener { it.start() }
                    setOnErrorListener { _, _, _ -> toast("Can't play $path"); true }
                    prepareAsync()
                }
            }
        }
    }

    // ----- helpers ---------------------------------------------------------------

    /** Edge to edge (Android 15+): the toolbar goes under the status bar, the rest above the navigation bar and keyboard. */
    private fun applyInsets() {
        val toolbar = findViewById<Toolbar>(R.id.toolbar)
        setActionBar(toolbar)
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        findViewById<View>(R.id.root).setOnApplyWindowInsetsListener { v, insets ->
            val b = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime())
            v.setPadding(b.left, 0, b.right, b.bottom)
            toolbar.setPadding(0, b.top, 0, 0)
            insets
        }
    }

    private fun post(block: () -> Unit) {
        main.post { if (!isDestroyed) block() }
    }

    private fun toast(msg: String) = Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()

    companion object {
        private const val BASE_URL = "https://odix.sample/"
        private const val PREF_LAST = "last"
        private const val REQUEST_OPEN = 1
        private const val MENU_OPEN = 1
        private const val MENU_DEMO = 2
        private const val MENU_INFO = 3
        private val AUDIO = setOf("mp3", "ogg", "opus", "oga", "spx", "wav", "m4a", "aac", "flac")

        private fun isResource(url: String) = url.startsWith("res://") || url.startsWith("sound://")

        /** The part after `scheme://`, decoded, without a query, fragment or trailing slash. */
        private fun linkPath(url: String): String =
            Uri.decode(url.substringAfter("://").substringBefore('#').substringBefore('?')).trimEnd('/')

        private fun mimeType(path: String): String {
            val ext = path.substringAfterLast('.', "").lowercase()
            return when (ext) {
                "css" -> "text/css"
                "js" -> "text/javascript"
                "svg" -> "image/svg+xml"
                else -> MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
            }
        }
    }
}
