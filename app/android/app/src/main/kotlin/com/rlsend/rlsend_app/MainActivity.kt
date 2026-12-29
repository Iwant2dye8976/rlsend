package com.rlsend.rlsend_app

import android.content.ContentUris
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.provider.Settings
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.io.FileOutputStream

class MainActivity : FlutterActivity() {
    private var multicastLock: WifiManager.MulticastLock? = null

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "com.rlsend/storage")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "hasAllFilesAccess" -> result.success(
                        Build.VERSION.SDK_INT < Build.VERSION_CODES.R ||
                            Environment.isExternalStorageManager()
                    )
                    "requestAllFilesAccess" -> {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
                            !Environment.isExternalStorageManager()
                        ) {
                            val intent = Intent(
                                Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                                Uri.parse("package:$packageName")
                            )
                            startActivity(intent)
                        }
                        result.success(null)
                    }
                    "resolveContentUri" -> {
                        val rawUri = call.argument<String>("uri")
                        if (rawUri.isNullOrBlank()) {
                            result.success(null)
                            return@setMethodCallHandler
                        }
                        try {
                            val resolved = resolveContentUri(this, Uri.parse(rawUri))
                            result.success(resolved)
                        } catch (_: Exception) {
                            result.success(null)
                        }
                    }
                    "copyContentUriToCache" -> {
                        val rawUri = call.argument<String>("uri")
                        val fallbackName = call.argument<String>("name") ?: "picked_file"
                        if (rawUri.isNullOrBlank()) {
                            result.success(null)
                            return@setMethodCallHandler
                        }
                        val appCtx = applicationContext
                        val mainHandler = Handler(Looper.getMainLooper())
                        Thread {
                            val copiedPath = copyUriToCacheFast(appCtx, Uri.parse(rawUri), fallbackName)
                            mainHandler.post { result.success(copiedPath) }
                        }.start()
                    }
                    else -> result.notImplemented()
                }
            }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ensureMulticastLock()
    }

    override fun onResume() {
        super.onResume()
        ensureMulticastLock()
    }

    override fun onDestroy() {
        multicastLock?.let { if (it.isHeld) it.release() }
        multicastLock = null
        super.onDestroy()
    }

    private fun ensureMulticastLock() {
        // Android drops incoming mDNS and UDP multicast packets without a MulticastLock.
        val lock = multicastLock ?: run {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            wifi?.createMulticastLock("rlsend-discovery")?.apply {
                setReferenceCounted(false)
            }.also { multicastLock = it }
        }
        if (lock != null && !lock.isHeld) {
            try {
                lock.acquire()
            } catch (_: Exception) {
            }
        }
    }

    private fun readablePathOrNull(candidate: String?): String? {
        if (candidate.isNullOrBlank()) return null
        val file = File(candidate)
        return if (file.exists() && file.isFile && file.canRead()) file.absolutePath else null
    }

    private fun queryDataColumn(
        context: Context,
        uri: Uri,
        selection: String? = null,
        selectionArgs: Array<String>? = null
    ): String? {
        return try {
            context.contentResolver.query(
                uri,
                arrayOf(MediaStore.MediaColumns.DATA),
                selection,
                selectionArgs,
                null
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(MediaStore.MediaColumns.DATA)
                    if (idx >= 0) readablePathOrNull(cursor.getString(idx)) else null
                } else {
                    null
                }
            }
        } catch (_: Exception) {
            null
        }
    }

    private fun resolveContentUri(context: Context, uri: Uri): String? {
        when (uri.scheme?.lowercase()) {
            "file" -> return readablePathOrNull(uri.path)
            "content" -> {}
            else -> return null
        }

        if (DocumentsContract.isDocumentUri(context, uri)) {
            val docId = DocumentsContract.getDocumentId(uri)
            when (uri.authority) {
                "com.android.externalstorage.documents" -> {
                    val parts = docId.split(":", limit = 2)
                    if (parts.size == 2) {
                        val vol = parts[0]
                        val rel = parts[1]
                        if (vol.equals("primary", ignoreCase = true)) {
                            return readablePathOrNull("${Environment.getExternalStorageDirectory()}/$rel")
                        }
                        readablePathOrNull("/storage/$vol/$rel")?.let { return it }
                    }
                }
                "com.android.providers.downloads.documents" -> {
                    if (docId.startsWith("raw:")) {
                        return readablePathOrNull(docId.removePrefix("raw:"))
                    }
                    val numericId = when {
                        docId.startsWith("msf:") -> docId.removePrefix("msf:").toLongOrNull()
                        else -> docId.toLongOrNull()
                    }
                    if (numericId != null) {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                            queryDataColumn(
                                context,
                                ContentUris.withAppendedId(
                                    MediaStore.Downloads.EXTERNAL_CONTENT_URI,
                                    numericId
                                )
                            )?.let { return it }
                        }
                        queryDataColumn(
                            context,
                            MediaStore.Files.getContentUri("external"),
                            "${MediaStore.MediaColumns._ID}=?",
                            arrayOf(numericId.toString())
                        )?.let { return it }
                        queryDataColumn(
                            context,
                            ContentUris.withAppendedId(
                                Uri.parse("content://downloads/public_downloads"),
                                numericId
                            )
                        )?.let { return it }
                    }
                }
                "com.android.providers.media.documents" -> {
                    val parts = docId.split(":", limit = 2)
                    if (parts.size == 2) {
                        val id = parts[1].toLongOrNull()
                        val contentUri = when (parts[0]) {
                            "image" -> MediaStore.Images.Media.EXTERNAL_CONTENT_URI
                            "video" -> MediaStore.Video.Media.EXTERNAL_CONTENT_URI
                            "audio" -> MediaStore.Audio.Media.EXTERNAL_CONTENT_URI
                            else -> MediaStore.Files.getContentUri("external")
                        }
                        if (id != null) {
                            queryDataColumn(
                                context,
                                contentUri,
                                "${MediaStore.MediaColumns._ID}=?",
                                arrayOf(id.toString())
                            )?.let { return it }
                        }
                    }
                }
            }
        }

        return queryDataColumn(context, uri)
    }

    /**
     * Fallback only for virtual/cloud content URIs that have no local filesystem path.
     * Uses a 1 MiB buffer without per-file fsync to avoid blocking Android I/O.
     */
    private fun copyUriToCacheFast(context: Context, uri: Uri, fallbackName: String): String? {
        val displayName = try {
            context.contentResolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME),
                null,
                null,
                null
            )?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            }
        } catch (_: Exception) {
            null
        } ?: fallbackName
        val safeName = displayName.replace(Regex("[\\\\/:*?\"<>|]"), "_")
        val dir = File(context.cacheDir, "rlsend_picked").apply { mkdirs() }
        var out = File(dir, safeName)
        var counter = 1
        while (out.exists()) {
            val dot = safeName.lastIndexOf('.')
            out = if (dot > 0) {
                File(dir, "${safeName.substring(0, dot)} ($counter)${safeName.substring(dot)}")
            } else {
                File(dir, "$safeName ($counter)")
            }
            counter++
        }
        return try {
            val input = context.contentResolver.openInputStream(uri) ?: return null
            input.use { src ->
                FileOutputStream(out).use { dst ->
                    src.copyTo(dst, bufferSize = 1024 * 1024)
                }
            }
            out.absolutePath
        } catch (_: Exception) {
            out.delete()
            null
        }
    }
}
