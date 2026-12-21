package com.futureos.cua

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.AccessibilityServiceInfo
import android.app.ActivityManager
import android.content.Context
import android.graphics.Rect
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.DisplayMetrics
import android.util.Log
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.BufferedWriter
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.ArrayDeque
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * Minimal FutureOS Computer Use accessibility companion service.
 *
 * Listens on 127.0.0.1:17331 and speaks the line-delimited JSON protocol
 * documented in README.md.
 */
class CuaAccessibilityService : AccessibilityService() {

    companion object {
        const val DEFAULT_PORT = 17331
        const val PROTOCOL_VERSION = 1
        private const val TAG = "FutureCua"
        private const val MAX_EVENTS = 64
        private const val MAIN_THREAD_TIMEOUT_MS = 1200L
        private const val DEFAULT_MAX_ELEMENTS = 400
        private const val DEFAULT_MAX_DEPTH = 12
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private var serverSocket: ServerSocket? = null
    @Volatile
    private var running = false

    private val eventsLock = Any()
    private val events = ArrayDeque<JSONObject>()
    private var eventSeq = 0L

    /** Nodes from the latest tree dump, keyed by the `nodeId` we hand out. */
    private val nodeCache = HashMap<String, AccessibilityNodeInfo>()
    private var lastPackage = ""
    private var lastWindowTitle = ""
    private var lastEvent: AccessibilityEvent? = null
    private var port = DEFAULT_PORT

    override fun onServiceConnected() {
        super.onServiceConnected()
        serviceInfo = serviceInfo?.apply {
            eventTypes = AccessibilityEvent.TYPES_ALL_MASK
            feedbackType = AccessibilityServiceInfo.FEEDBACK_GENERIC
            flags = flags or
                AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS or
                AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS or
                AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
            notificationTimeout = 100
        }
        Log.i(TAG, "onServiceConnected, starting server on port $port")
        startServer()
    }

    override fun onDestroy() {
        Log.i(TAG, "onDestroy, stopping server")
        running = false
        runCatching { serverSocket?.close() }
        serverSocket = null
        super.onDestroy()
    }

    override fun onInterrupt() = Unit

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        if (event == null) return
        lastEvent = event
        val packageName = event.packageName?.toString().orEmpty()
        if (packageName.isNotEmpty()) lastPackage = packageName
        val className = event.className?.toString().orEmpty()
        if (event.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED && className.isNotEmpty()) {
            lastWindowTitle = className.substringAfterLast('.').substringAfterLast('$')
        }
        val entry = JSONObject().apply {
            put("event", "accessibility")
            put("type", AccessibilityEvent.eventTypeToString(event.eventType))
            put("package", packageName)
            put("className", className)
            put("text", event.text?.joinToString(" ").orEmpty())
            put("contentChangeTypes", event.contentChangeTypes)
        }
        synchronized(eventsLock) {
            eventSeq += 1
            entry.put("seq", eventSeq)
            events.addLast(entry)
            while (events.size > MAX_EVENTS) events.removeFirst()
        }
    }

    private fun startServer() {
        if (running) return
        running = true
        thread(name = "future-cua-server", isDaemon = true) {
            var socket: ServerSocket? = null
            try {
                socket = ServerSocket(port, 8, InetAddress.getByName("127.0.0.1"))
                serverSocket = socket
                Log.i(TAG, "server listening on 127.0.0.1:$port")
                while (running) {
                    val client = try {
                        socket.accept()
                    } catch (error: Exception) {
                        if (!running) break
                        continue
                    }
                    thread(name = "future-cua-client", isDaemon = true) {
                        handleClient(client)
                    }
                }
            } catch (error: Exception) {
                Log.w(TAG, "server error", error)
                // Port in use or service shutting down; the helper keeps its
                // shell fallback path when the service is unreachable.
            } finally {
                runCatching { socket?.close() }
            }
        }
    }

    private fun handleClient(client: Socket) {
        try {
            client.use { socket ->
                socket.soTimeout = 5000
                val reader = BufferedReader(InputStreamReader(socket.getInputStream(), Charsets.UTF_8))
                val writer = BufferedWriter(OutputStreamWriter(socket.getOutputStream(), Charsets.UTF_8))
                while (running) {
                    val line = reader.readLine() ?: break
                    if (line.isBlank()) continue
                    val response = handleLine(line)
                    writer.write(response.toString())
                    writer.write("\n")
                    writer.flush()
                }
            }
        } catch (error: Exception) {
            Log.w(TAG, "client error", error)
        }
    }

    private fun handleLine(line: String): JSONObject {
        var request: JSONObject
        try {
            request = JSONObject(line)
        } catch (error: Exception) {
            return errorResponse("", "invalid JSON: ${error.message}")
        }
        val id = request.opt("id")?.toString() ?: ""
        val op = request.optString("op", "")
        return try {
            val result = when (op) {
                "ping" -> JSONObject().apply {
                    put("service", "future-cua-android")
                    put("protocol", PROTOCOL_VERSION)
                }
                "status" -> onMain { statusResult() }
                "frontmost" -> onMain { frontmostResult() }
                "tree" -> onMain {
                    val maxElements = request.optInt("maxElements", DEFAULT_MAX_ELEMENTS)
                        .coerceIn(1, 2000)
                    val maxDepth = request.optInt("maxDepth", DEFAULT_MAX_DEPTH)
                        .coerceIn(0, 64)
                    treeResult(maxElements, maxDepth)
                }
                "invoke" -> onMain { invokeResult(nodeId(request)) }
                "select" -> onMain { selectResult(nodeId(request)) }
                "setValue" -> onMain { setValueResult(nodeId(request), request.optString("value", "")) }
                "events" -> eventsResult(request.optLong("since", 0L))
                else -> return errorResponse(id, "unknown op: $op")
            }
            JSONObject().apply {
                put("id", id)
                put("ok", true)
                put("result", result)
            }
        } catch (error: Exception) {
            errorResponse(id, error.message ?: error.javaClass.simpleName)
        }
    }

    private fun nodeId(request: JSONObject): String {
        val value = request.opt("nodeId") ?: request.opt("id") ?: ""
        val id = value.toString()
        if (id.isEmpty()) throw IllegalArgumentException("missing nodeId")
        return id
    }

    private fun errorResponse(id: String, message: String): JSONObject = JSONObject().apply {
        put("id", id)
        put("ok", false)
        put("error", message)
    }

    /** Runs tree/action work on the main looper with a bounded wait. */
    private fun <T> onMain(block: () -> T): T {
        if (Looper.myLooper() == Looper.getMainLooper()) return block()
        var result: T? = null
        var failure: Throwable? = null
        val latch = CountDownLatch(1)
        mainHandler.post {
            try {
                result = block()
            } catch (error: Throwable) {
                failure = error
            } finally {
                latch.countDown()
            }
        }
        if (!latch.await(MAIN_THREAD_TIMEOUT_MS, TimeUnit.MILLISECONDS)) {
            throw IllegalStateException("main thread timed out")
        }
        failure?.let { throw it }
        @Suppress("UNCHECKED_CAST")
        return result as T
    }

    private fun statusResult(): JSONObject {
        val metrics: DisplayMetrics = resources.displayMetrics
        return JSONObject().apply {
            put("screenWidth", metrics.widthPixels)
            put("screenHeight", metrics.heightPixels)
            put("accessibility", true)
        }
    }

    private fun frontmostResult(): JSONObject {
        val root = activeRoot()
        val packageName = root?.packageName?.toString()?.takeIf { it.isNotEmpty() } ?: lastPackage
        if (packageName.isEmpty()) throw IllegalStateException("no active window")
        return JSONObject().apply {
            put("package", packageName)
            put("app", packageName)
            put("bundleId", packageName)
            put("pid", pidForPackage(packageName))
            put("windowTitle", lastWindowTitle)
        }
    }

    private fun pidForPackage(packageName: String): Int {
        val manager = getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return 0
        return manager.runningAppProcesses
            ?.firstOrNull { it.processName == packageName }
            ?.pid ?: 0
    }

    private fun activeRoot(): AccessibilityNodeInfo? {
        val active = rootInActiveWindow
        if (active != null) return active
        return windows.firstNotNullOfOrNull { it.root }
    }

    private fun eventsResult(since: Long): JSONObject {
        val list = JSONArray()
        synchronized(eventsLock) {
            for (entry in events) {
                if (entry.optLong("seq", 0L) > since) list.put(entry)
            }
        }
        return JSONObject().apply {
            put("events", list)
            put("latestSeq", synchronized(eventsLock) { eventSeq })
        }
    }

    private fun treeResult(maxElements: Int, maxDepth: Int): JSONObject {
        val root = activeRoot() ?: throw IllegalStateException("no active window")
        val packageName = root.packageName?.toString().orEmpty()
        val nodes = JSONArray()
        nodeCache.clear()
        var nextId = 0
        var visited = 0
        var truncated = false
        val stack = ArrayDeque<Pair<AccessibilityNodeInfo, Int>>()
        stack.addLast(root to 0)
        while (stack.isNotEmpty()) {
            val (node, depth) = stack.removeLast()
            visited += 1
            if (visited > maxElements) {
                truncated = true
                break
            }
            if (depth > maxDepth) {
                truncated = true
                continue
            }
            val nodeId = "n${nextId++}"
            nodeCache[nodeId] = node
            val json = nodeJson(nodeId, node, depth)
            nodes.put(json)
            // Push children in reverse so the serialized order matches the
            // on-screen top-to-bottom, left-to-right traversal order.
            val children = ArrayList<AccessibilityNodeInfo>()
            for (index in 0 until node.childCount) {
                node.getChild(index)?.let { children.add(it) }
            }
            for (child in children.asReversed()) {
                stack.addLast(child to depth + 1)
            }
        }
        return JSONObject().apply {
            put("package", packageName)
            put("app", packageName)
            put("pid", pidForPackage(packageName))
            put("windowTitle", lastWindowTitle)
            put("truncated", truncated)
            put("nodes", nodes)
        }
    }

    private fun nodeJson(nodeId: String, node: AccessibilityNodeInfo, depth: Int): JSONObject {
        val className = node.className?.toString().orEmpty()
        val simple = className.substringAfterLast('.')
        val role = roleFor(simple)
        val text = node.text?.toString()?.trim().orEmpty()
        val description = node.contentDescription?.toString()?.trim().orEmpty()
        val editable = role == "textfield"
        val clickable = node.isClickable || node.isLongClickable
        val selectable = node.isSelected || node.isCheckable
        val settable = editable && node.isEditable
        val actionable = clickable || selectable || settable
        val resourceId = node.viewIdResourceName?.substringAfter(':')?.substringAfter('/').orEmpty()
        val bounds = Rect()
        node.getBoundsInScreen(bounds)
        val patterns = JSONArray()
        if (clickable) patterns.put("Click")
        if (selectable) patterns.put("Select")
        if (settable) patterns.put("SetText")
        return JSONObject().apply {
            put("nodeId", nodeId)
            put("depth", depth)
            put("role", role)
            if (text.isNotEmpty()) {
                if (editable) put("value", text) else put("title", text)
            }
            if (description.isNotEmpty()) put("description", description)
            if (resourceId.isNotEmpty()) {
                put("id", resourceId)
                put("resourceId", resourceId)
            }
            put("className", className)
            put(
                "bounds",
                JSONArray().put(bounds.left).put(bounds.top).put(bounds.right).put(bounds.bottom)
            )
            put("actionable", actionable)
            put("invokable", clickable)
            put("selectable", selectable)
            put("settable", settable)
            put("focused", node.isFocused)
            put("selected", node.isSelected)
            put("enabled", node.isEnabled)
            put("valueWritable", settable)
            put("patterns", patterns)
        }
    }

    private fun roleFor(simple: String): String = when (simple) {
        "Button", "ImageButton", "MaterialButton" -> "button"
        "TextView" -> "textview"
        "EditText", "AutoCompleteTextView", "TextInputEditText" -> "textfield"
        "CheckBox" -> "checkbox"
        "RadioButton" -> "radio"
        "Switch", "SwitchCompat", "MaterialSwitch" -> "switch"
        "ImageView" -> "image"
        "RecyclerView", "ListView", "GridView" -> "list"
        "ScrollView", "HorizontalScrollView", "NestedScrollView" -> "scrollarea"
        "FrameLayout", "LinearLayout", "RelativeLayout", "ConstraintLayout",
        "CoordinatorLayout", "ViewGroup" -> "group"
        "View" -> "view"
        "" -> "node"
        else -> simple.replace(Regex("([a-z0-9])([A-Z])"), "$1_$2").lowercase()
    }

    private fun cachedNode(nodeId: String): AccessibilityNodeInfo {
        val node = nodeCache[nodeId] ?: throw IllegalStateException("stale nodeId: $nodeId")
        node.refresh()
        return node
    }

    private fun invokeResult(nodeId: String): JSONObject {
        val node = cachedNode(nodeId)
        var action = "ACTION_CLICK"
        var performed = node.performAction(AccessibilityNodeInfo.ACTION_CLICK)
        if (!performed) {
            action = "ACTION_SELECT"
            performed = node.performAction(AccessibilityNodeInfo.ACTION_SELECT)
        }
        if (!performed) throw IllegalStateException("node $nodeId rejected ACTION_CLICK/ACTION_SELECT")
        return JSONObject().apply {
            put("message", "invoked with accessibility action ($action)")
            put("action", action)
        }
    }

    private fun selectResult(nodeId: String): JSONObject {
        val node = cachedNode(nodeId)
        val performed = node.performAction(AccessibilityNodeInfo.ACTION_SELECT)
        if (!performed) throw IllegalStateException("node $nodeId rejected ACTION_SELECT")
        return JSONObject().apply {
            put("message", "selected with accessibility action (ACTION_SELECT)")
            put("action", "ACTION_SELECT")
        }
    }

    private fun setValueResult(nodeId: String, value: String): JSONObject {
        val node = cachedNode(nodeId)
        if (!node.isFocused) node.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
        val arguments = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, value)
        }
        val performed = node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, arguments)
        if (!performed) throw IllegalStateException("node $nodeId rejected ACTION_SET_TEXT")
        return JSONObject().apply {
            put("message", "text set with accessibility action (ACTION_SET_TEXT)")
            put("action", "ACTION_SET_TEXT")
        }
    }
}
