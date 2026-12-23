package com.futureos.cua

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.AccessibilityServiceInfo
import android.accessibilityservice.AccessibilityService.ScreenshotResult
import android.accessibilityservice.AccessibilityService.TakeScreenshotCallback
import android.app.ActivityManager
import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.BufferedWriter
import java.io.ByteArrayOutputStream
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.ArrayDeque
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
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
        const val PROTOCOL_VERSION = 2
        private const val TAG = "FutureCua"
        private const val MAX_EVENTS = 64
        private const val MAIN_THREAD_TIMEOUT_MS = 1200L
        private const val SCREENSHOT_TIMEOUT_MS = 2500L
        private const val RECEIPT_LIMIT = 32
        private const val RECEIPT_TTL_MS = 60_000L
        private const val IMAGE_LIMIT = 12
        private const val IMAGE_TTL_MS = 30_000L
        private const val DEFAULT_MAX_ELEMENTS = 400
        private const val DEFAULT_MAX_DEPTH = 12
    }

    private val helperEpoch: String = UUID.randomUUID().toString()

    private val mainHandler = Handler(Looper.getMainLooper())
    private var serverSocket: ServerSocket? = null
    @Volatile
    private var running = false

    private val eventsLock = Any()
    private val events = ArrayDeque<JSONObject>()
    private var eventSeq = 0L

    /** Nodes from the latest tree dump per session, keyed by the `nodeId` we hand out. */
    private val nodeCacheLock = Any()
    private val sessionNodeCaches = HashMap<String, HashMap<String, AccessibilityNodeInfo>>()
    private val sessionTreeRevisions = HashMap<String, Long>()
    private var treeRevisionSeq = 0L
    private val receiptLock = Any()
    private val receipts = LinkedHashMap<String, Pair<Long, JSONObject>>()
    private val imageLock = Any()
    private val imageHandles = LinkedHashMap<String, Pair<Long, JSONObject>>()
    private var imageSeq = 0L
    private var lastPackage = ""
    private var lastWindowTitle = ""
    @Volatile
    private var lastEvent: AccessibilityEvent? = null
    @Volatile
    private var lastRotation: Int = -1
    private var port = DEFAULT_PORT

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        lastRotation = currentRotation()
        synchronized(nodeCacheLock) { sessionNodeCaches.clear() }
    }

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
        if (event.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) {
            lastWindowTitle = if (className.isNotEmpty()) {
                className.substringAfterLast('.').substringAfterLast('$')
            } else {
                ""
            }
        }
        val entry = JSONObject().apply {
            put("event", "accessibility")
            put("type", AccessibilityEvent.eventTypeToString(event.eventType))
            put("package", packageName)
            put("className", className)
            put("text", event.text.joinToString(" ").orEmpty())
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
        val requestId = request.optString("requestId", "").trim()
        val sessionKey = request.optString("sessionId", "").trim()
        val requestedEpoch = request.optString("helperEpoch", "").trim()
        val deadlineMs = request.opt("deadlineMs")
        val includeImage = if (request.has("includeImage")) {
            request.optBoolean("includeImage", true)
        } else {
            true
        }
        val timeoutMs = boundedMainTimeout(deadlineMs)
        val response = try {
            if (requestedEpoch.isNotEmpty() && requestedEpoch != helperEpoch &&
                op != "status" && op != "capabilities"
            ) {
                errorResponseWithCode(
                    id,
                    "helperEpoch $requestedEpoch does not match running helper epoch $helperEpoch",
                    "stale_epoch"
                ).also { decorateProtocol(it, request, requestId, sessionKey, deadlineMs) }
            } else {
                when (op) {
                    "ping" -> JSONObject().apply {
                        put("service", "future-cua-android")
                        put("protocol", PROTOCOL_VERSION)
                        put("helperEpoch", helperEpoch)
                    }
                    "status" -> onMain(timeoutMs) { statusResult() }
                    "frontmost" -> onMain(timeoutMs) { frontmostResult() }
                    "tree" -> onMain(timeoutMs) {
                        val maxElements = request.optInt("maxElements", DEFAULT_MAX_ELEMENTS)
                            .coerceIn(1, 2000)
                        val maxDepth = request.optInt("maxDepth", DEFAULT_MAX_DEPTH)
                            .coerceIn(0, 64)
                        treeResult(sessionKey, maxElements, maxDepth)
                    }
                    "invoke" -> onMain(timeoutMs) { invokeResult(sessionKey, nodeId(request)) }
                    "select" -> onMain(timeoutMs) { selectResult(sessionKey, nodeId(request)) }
                    "setValue" -> onMain(timeoutMs) {
                        setValueResult(sessionKey, nodeId(request), request.optString("value", ""))
                    }
                    "screenshot" -> screenshotResult(includeImage)
                    "image" -> imageResult(request.optString("imageId", ""))
                    "events" -> eventsResult(request.optLong("since", 0L))
                    "capabilities" -> capabilitiesResult()
                    "receipt" -> {
                        if (requestId.isEmpty()) {
                            errorResponseWithCode(id, "missing requestId", "bad_request")
                        } else {
                            val cached = synchronized(receiptLock) {
                                pruneReceipts()
                                receipts[requestId]?.second
                            }
                            cached ?: errorResponseWithCode(
                                id,
                                "No recent receipt for requestId $requestId",
                                "not_found"
                            )
                        }
                    }
                    else -> throw IllegalArgumentException("unknown op: $op")
                }.let { result ->
                    JSONObject().apply {
                        put("id", id)
                        put("ok", true)
                        put("result", result)
                        decorateProtocol(this, request, requestId, sessionKey, deadlineMs)
                    }
                }
            }
        } catch (error: Exception) {
            errorResponse(id, error.message ?: error.javaClass.simpleName).also {
                decorateProtocol(it, request, requestId, sessionKey, deadlineMs)
            }
        }
        if (requestId.isNotEmpty() && op != "receipt") {
            synchronized(receiptLock) {
                pruneReceipts()
                receipts[requestId] = System.currentTimeMillis() to JSONObject(response.toString())
                while (receipts.size > RECEIPT_LIMIT) {
                    receipts.remove(receipts.keys.first())
                }
            }
        }
        return response
    }

    private fun decorateProtocol(
        target: JSONObject,
        request: JSONObject,
        requestId: String,
        sessionKey: String,
        deadlineMs: Any?
    ) {
        target.put("helperEpoch", helperEpoch)
        if (sessionKey.isNotEmpty()) target.put("sessionId", sessionKey)
        if (requestId.isNotEmpty()) target.put("requestId", requestId)
        request.opt("target")?.let { target.put("target", it) }
        if (deadlineMs != null && deadlineMs != JSONObject.NULL) target.put("deadlineMs", deadlineMs)
    }

    private fun boundedMainTimeout(deadlineMs: Any?): Long {
        if (deadlineMs == null || deadlineMs == JSONObject.NULL) return MAIN_THREAD_TIMEOUT_MS
        val value = when (deadlineMs) {
            is Number -> deadlineMs.toDouble()
            is String -> deadlineMs.trim().toDoubleOrNull() ?: return MAIN_THREAD_TIMEOUT_MS
            else -> return MAIN_THREAD_TIMEOUT_MS
        }
        if (!value.isFinite()) return MAIN_THREAD_TIMEOUT_MS
        val budget = if (value > 100_000_000_000.0) {
            value - System.currentTimeMillis().toDouble()
        } else {
            value
        }
        return budget.toLong().coerceIn(1L, MAIN_THREAD_TIMEOUT_MS)
    }

    private fun pruneReceipts() {
        val cutoff = System.currentTimeMillis() - RECEIPT_TTL_MS
        val iterator = receipts.entries.iterator()
        while (iterator.hasNext()) {
            if (iterator.next().value.first < cutoff) iterator.remove()
        }
    }

    private fun capabilitiesResult(): JSONObject = JSONObject().apply {
        put("service", "future-cua-android")
        put("protocol", PROTOCOL_VERSION)
        put("helperEpoch", helperEpoch)
        put("features", JSONArray().apply {
            put("protocol_v2")
            put("session_scope")
            put("deadline")
            put("receipts")
            put("image_handle")
            put("system_screenshot")
            put("rotation_ime_state")
        })
        put("ops", JSONArray().apply {
            for (name in listOf(
                "ping", "status", "frontmost", "tree", "invoke", "select",
                "setValue", "screenshot", "image", "events", "capabilities", "receipt"
            )) put(name)
        })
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

    private fun errorResponseWithCode(id: String, message: String, code: String): JSONObject =
        errorResponse(id, message).apply { put("code", code) }

    /** Runs tree/action work on the main looper with a bounded wait. */
    private fun <T> onMain(timeoutMs: Long = MAIN_THREAD_TIMEOUT_MS, block: () -> T): T {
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
        if (!latch.await(timeoutMs, TimeUnit.MILLISECONDS)) {
            throw IllegalStateException("main thread timed out")
        }
        failure?.let { throw it }
        @Suppress("UNCHECKED_CAST")
        return result as T
    }

    @Suppress("DEPRECATION")
    private fun currentRotation(): Int = try {
        val manager = getSystemService(Context.WINDOW_SERVICE) as? WindowManager
        manager?.defaultDisplay?.rotation ?: -1
    } catch (_: Throwable) {
        -1
    }

    private fun accessibilityWindows(): List<AccessibilityWindowInfo> = try {
        windows?.filterNotNull().orEmpty()
    } catch (_: Throwable) {
        emptyList()
    }

    private fun imeVisible(): Boolean = accessibilityWindows().any {
        it.type == AccessibilityWindowInfo.TYPE_INPUT_METHOD
    }

    /**
     * Chooses the active application window for frontmost/tree queries. Prefers
     * real application windows over the soft keyboard (IME) and system windows
     * so a visible keyboard or a split-screen system bar is not reported as the
     * foreground app; falls back to the highest-layer window when none is active.
     */
    private fun activeWindowInfo(): AccessibilityWindowInfo? {
        val all = accessibilityWindows()
        if (all.isEmpty()) return null
        val appPool = all.filter {
            it.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD &&
                it.type != AccessibilityWindowInfo.TYPE_SYSTEM
        }
        val pool = appPool.ifEmpty { all }
        return pool.filter { it.isActive }.maxByOrNull { it.layer }
            ?: pool.filter { it.isFocused }.maxByOrNull { it.layer }
            ?: pool.maxByOrNull { it.layer }
    }

    private fun statusResult(): JSONObject {
        val metrics: DisplayMetrics = resources.displayMetrics
        val rotation = currentRotation()
        lastRotation = rotation
        return JSONObject().apply {
            put("screenWidth", metrics.widthPixels)
            put("screenHeight", metrics.heightPixels)
            put("rotation", rotation)
            put("imeVisible", imeVisible())
            put("configurationRotation", lastRotation)
            put("accessibility", true)
        }
    }

    private fun frontmostResult(): JSONObject {
        val window = activeWindowInfo()
        val root = window?.root ?: activeRoot()
        val packageName = root?.packageName?.toString()?.takeIf { it.isNotEmpty() }
            ?: window?.root?.packageName?.toString()?.takeIf { it.isNotEmpty() }
            ?: lastPackage
        if (packageName.isEmpty()) throw IllegalStateException("no active window")
        val title = window?.title?.toString()?.takeIf { it.isNotBlank() } ?: lastWindowTitle
        return JSONObject().apply {
            put("package", packageName)
            put("app", packageName)
            put("bundleId", packageName)
            put("pid", pidForPackage(packageName))
            put("windowTitle", title)
            put("rotation", currentRotation())
            put("imeVisible", imeVisible())
            if (window != null) put("windowType", window.type)
        }
    }

    private fun pidForPackage(packageName: String): Int {
        val manager = getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return 0
        return manager.runningAppProcesses
            ?.firstOrNull { it.processName == packageName }
            ?.pid ?: 0
    }

    private fun activeRoot(): AccessibilityNodeInfo? {
        activeWindowInfo()?.root?.let { return it }
        val active = rootInActiveWindow
        if (active != null) return active
        return accessibilityWindows().firstNotNullOfOrNull { it.root }
    }

    /**
     * One-shot screenshot through the accessibility service
     * (`AccessibilityService.takeScreenshot`, API 30+). Requires
     * `android:canTakeScreenshot="true"` in the service config. Returns PNG
     * bytes base64-encoded; the hardware buffer is released in `finally` and
     * the software copy is recycled after compression so repeated calls do
     * not retain graphics buffers.
     */
    private fun screenshotResult(includeImage: Boolean): JSONObject {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            throw IllegalStateException("takeScreenshot requires Android 11 (API 30)")
        }
        var result: ScreenshotResult? = null
        var failure: Throwable? = null
        val latch = CountDownLatch(1)
        val executor = Executor { command ->
            thread(name = "future-cua-screenshot", isDaemon = true) { command.run() }
        }
        try {
            takeScreenshot(Display.DEFAULT_DISPLAY, executor, object : TakeScreenshotCallback {
                override fun onSuccess(screenshot: ScreenshotResult) {
                    result = screenshot
                    latch.countDown()
                }

                override fun onFailure(errorCode: Int) {
                    failure = IllegalStateException("takeScreenshot failed with error $errorCode")
                    latch.countDown()
                }
            })
        } catch (error: Throwable) {
            failure = error
            latch.countDown()
        }
        if (!latch.await(SCREENSHOT_TIMEOUT_MS, TimeUnit.MILLISECONDS)) {
            throw IllegalStateException("takeScreenshot timed out after ${SCREENSHOT_TIMEOUT_MS}ms")
        }
        failure?.let { throw it }
        val shot = result ?: throw IllegalStateException("takeScreenshot returned no result")
        val buffer = shot.hardwareBuffer
        val hardwareBitmap = Bitmap.wrapHardwareBuffer(buffer, shot.colorSpace)
            ?: throw IllegalStateException("wrapHardwareBuffer returned null")
        var softwareBitmap: Bitmap? = null
        try {
            val software = hardwareBitmap.copy(Bitmap.Config.ARGB_8888, false)
                ?: throw IllegalStateException("screenshot bitmap copy failed")
            softwareBitmap = software
            val stream = ByteArrayOutputStream()
            val compressed = software.compress(Bitmap.CompressFormat.PNG, 100, stream)
            if (!compressed) throw IllegalStateException("screenshot PNG compression failed")
            val bytes = stream.toByteArray()
            val rotation = currentRotation()
            lastRotation = rotation
            val payload = JSONObject().apply {
                put("format", "png")
                put("width", software.width)
                put("height", software.height)
                put("bytes", bytes.size)
                put("rotation", rotation)
                put("source", "accessibility_takeScreenshot")
                put("data", Base64.encodeToString(bytes, Base64.NO_WRAP))
            }
            val imageId = synchronized(imageLock) {
                pruneImages()
                imageSeq += 1
                val newId = "img-$imageSeq"
                imageHandles[newId] = System.currentTimeMillis() to JSONObject(payload.toString())
                while (imageHandles.size > IMAGE_LIMIT) {
                    imageHandles.remove(imageHandles.keys.first())
                }
                newId
            }
            payload.put("imageId", imageId)
            if (!includeImage) {
                payload.remove("data")
                payload.put("imageOmitted", true)
            }
            return payload
        } finally {
            runCatching { softwareBitmap?.recycle() }
            runCatching { hardwareBitmap.recycle() }
            runCatching { buffer.close() }
        }
    }

    private fun pruneImages() {
        val cutoff = System.currentTimeMillis() - IMAGE_TTL_MS
        val iterator = imageHandles.entries.iterator()
        while (iterator.hasNext()) {
            if (iterator.next().value.first < cutoff) iterator.remove()
        }
    }

    private fun imageResult(imageId: String): JSONObject {
        if (imageId.isEmpty()) return JSONObject().apply { put("code", "image_expired") }
        val stored = synchronized(imageLock) {
            pruneImages()
            imageHandles[imageId]?.second
        } ?: return JSONObject().apply { put("code", "image_expired") }
        return JSONObject().apply {
            put("image", stored.optString("data"))
            put("mime", "image/png")
            put("imageId", imageId)
            put("width", stored.optInt("width", 0))
            put("height", stored.optInt("height", 0))
            put("rotation", stored.optInt("rotation", 0))
        }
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

    private fun treeResult(sessionKey: String, maxElements: Int, maxDepth: Int): JSONObject {
        val window = activeWindowInfo()
        val root = window?.root ?: activeRoot() ?: throw IllegalStateException("no active window")
        val packageName = root.packageName?.toString().orEmpty()
        val nodes = JSONArray()
        val revision = synchronized(nodeCacheLock) {
            sessionNodeCaches[sessionKey] = HashMap()
            treeRevisionSeq += 1
            sessionTreeRevisions[sessionKey] = treeRevisionSeq
            treeRevisionSeq
        }
        var nextId = 0
        var visited = 0
        var truncated = false
        var focusedNodeId: String? = null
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
            synchronized(nodeCacheLock) { sessionNodeCaches[sessionKey]?.put(nodeId, node) }
            if (focusedNodeId == null && node.isFocused) focusedNodeId = nodeId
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
        val title = window?.title?.toString()?.takeIf { it.isNotBlank() } ?: lastWindowTitle
        return JSONObject().apply {
            put("package", packageName)
            put("app", packageName)
            put("pid", pidForPackage(packageName))
            put("windowTitle", title)
            put("rotation", currentRotation())
            put("imeVisible", imeVisible())
            if (focusedNodeId != null) put("focusedNodeId", focusedNodeId)
            put("treeRevision", revision)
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

    private fun cachedNode(sessionKey: String, nodeId: String): AccessibilityNodeInfo {
        val node = synchronized(nodeCacheLock) { sessionNodeCaches[sessionKey]?.get(nodeId) }
            ?: throw IllegalStateException("stale nodeId: $nodeId")
        if (!node.refresh()) {
            synchronized(nodeCacheLock) { sessionNodeCaches[sessionKey]?.remove(nodeId) }
            throw IllegalStateException("stale nodeId: $nodeId (node is no longer in the active window)")
        }
        return node
    }

    private fun invokeResult(sessionKey: String, nodeId: String): JSONObject {
        val node = cachedNode(sessionKey, nodeId)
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

    private fun selectResult(sessionKey: String, nodeId: String): JSONObject {
        val node = cachedNode(sessionKey, nodeId)
        val performed = node.performAction(AccessibilityNodeInfo.ACTION_SELECT)
        if (!performed) throw IllegalStateException("node $nodeId rejected ACTION_SELECT")
        return JSONObject().apply {
            put("message", "selected with accessibility action (ACTION_SELECT)")
            put("action", "ACTION_SELECT")
        }
    }

    private fun setValueResult(sessionKey: String, nodeId: String, value: String): JSONObject {
        val node = cachedNode(sessionKey, nodeId)
        if (!node.isEditable) throw IllegalStateException("node $nodeId is not editable")
        if (!node.isFocused) {
            val focusRequested = node.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
            var focused = false
            for (attempt in 0 until 3) {
                if (node.refresh() && node.isFocused) {
                    focused = true
                    break
                }
                if (attempt < 2) Thread.sleep(15)
            }
            if (!focused) {
                val reason = if (focusRequested) "focus was accepted but node did not become focused" else "ACTION_FOCUS rejected"
                throw IllegalStateException("could not focus node $nodeId before set text: $reason")
            }
        }
        val arguments = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, value)
        }
        val performed = node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, arguments)
        if (!performed) throw IllegalStateException("node $nodeId rejected ACTION_SET_TEXT")
        // Verify the write landed on the node instead of trusting the action
        // boolean: some editors accept ACTION_SET_TEXT but ignore it while the
        // IME connection is being replaced or the field is mid-composition.
        // Empty fields on some Android versions expose their hint as
        // `node.text`; treat hint text as empty when an empty value is set.
        val hint = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            node.hintText?.toString().orEmpty()
        } else {
            ""
        }
        var actual = ""
        var verified = false
        for (attempt in 0 until 3) {
            node.refresh()
            val rawActual = node.text?.toString().orEmpty()
            actual = if (value.isEmpty() && hint.isNotEmpty() && rawActual == hint) "" else rawActual
            verified = if (node.isPassword) {
                // Password editors may mask text; accept a same-length mask or
                // the exact value when the provider exposes it.
                actual == value || (value.isNotEmpty() && actual.length == value.length)
            } else {
                actual == value
            }
            if (verified) break
            if (attempt < 2) Thread.sleep(15)
        }
        if (!verified) {
            val expected = if (node.isPassword) "<password length ${value.length}>" else value
            val shown = if (node.isPassword) "<password length ${actual.length}>" else actual
            throw IllegalStateException(
                "ACTION_SET_TEXT result mismatch for node $nodeId: expected \"$expected\", got \"$shown\""
            )
        }
        return JSONObject().apply {
            put("message", "text set with accessibility action (ACTION_SET_TEXT, verified)")
            put("action", "ACTION_SET_TEXT")
            put("verified", true)
            put("focused", node.isFocused)
            put("imeVisible", imeVisible())
        }
    }
}
