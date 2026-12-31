package com.rlsend.rlsend_app

import android.Manifest
import android.app.DownloadManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ContentUris
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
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
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.io.FileOutputStream

class MainActivity : FlutterActivity() {
    companion object {
        private const val TRANSFER_CHANNEL_ID = "rlsend_transfers"
        private const val TRANSFER_NOTIFICATION_ID = 41234
        private const val REQ_POST_NOTIFICATIONS = 41235
    }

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
                    "getDeviceName" -> result.success(readDeviceName(this))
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
                    "updateTransferNotification" -> {
                        val title = call.argument<String>("title") ?: "rlsend"
                        val body = call.argument<String>("body") ?: ""
                        val progress = call.argument<Int>("progress") ?: 0
                        val indeterminate = call.argument<Boolean>("indeterminate") ?: false
                        val ongoing = call.argument<Boolean>("ongoing") ?: false
                        val isSend = call.argument<Boolean>("isSend") ?: true
                        val completed = call.argument<Boolean>("completed") ?: false
                        showTransferNotification(
                            title = title,
                            body = body,
                            progress = progress,
                            indeterminate = indeterminate,
                            ongoing = ongoing,
                            isSend = isSend,
                            completed = completed,
                        )
                        result.success(null)
                    }
                    "clearTransferNotification" -> {
                        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
                        nm?.cancel(TRANSFER_NOTIFICATION_ID)
                        result.success(null)
                    }
                    "openFile" -> {
                        val path = call.argument<String>("path")
                        result.success(!path.isNullOrBlank() && openLocalFile(path))
                    }
                    "openFolder" -> {
                        val path = call.argument<String>("path")
                        result.success(!path.isNullOrBlank() && openLocalFolder(path))
                    }
                    else -> result.notImplemented()
                }
            }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ensureMulticastLock()
        ensureTransferNotificationChannel()
        requestNotificationPermissionIfNeeded()
    }

    private fun ensureTransferNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
            if (nm.getNotificationChannel(TRANSFER_CHANNEL_ID) == null) {
                val channel = NotificationChannel(
                    TRANSFER_CHANNEL_ID,
                    "File transfers",
                    NotificationManager.IMPORTANCE_LOW
                ).apply {
                    description = "Shows progress while sending or receiving files"
                    setShowBadge(false)
                }
                nm.createNotificationChannel(channel)
            }
        }
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(
                    arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                    REQ_POST_NOTIFICATIONS
                )
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun showTransferNotification(
        title: String,
        body: String,
        progress: Int,
        indeterminate: Boolean,
        ongoing: Boolean,
        isSend: Boolean,
        completed: Boolean,
    ) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        ensureTransferNotificationChannel()
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val piFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        } else {
            PendingIntent.FLAG_UPDATE_CURRENT
        }
        val pendingIntent = PendingIntent.getActivity(this, 0, openIntent, piFlags)
        val smallIcon = when {
            completed -> android.R.drawable.stat_sys_download_done
            isSend -> android.R.drawable.stat_sys_upload
            else -> android.R.drawable.stat_sys_download
        }
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, TRANSFER_CHANNEL_ID)
        } else {
            Notification.Builder(this)
        }
        builder
            .setSmallIcon(smallIcon)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(Notification.BigTextStyle().bigText(body))
            .setContentIntent(pendingIntent)
            .setOnlyAlertOnce(true)
            .setOngoing(ongoing)
            .setAutoCancel(!ongoing)
        if (ongoing) {
            builder.setProgress(100, progress.coerceIn(0, 100), indeterminate)
        } else {
            builder.setProgress(0, 0, false)
        }
        nm.notify(TRANSFER_NOTIFICATION_ID, builder.build())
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

    private fun openLocalFile(path: String): Boolean {
        return try {
            val file = File(path)
            if (!file.exists()) return false
            if (file.isDirectory) return openLocalFolder(path)
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            val mime = MimeTypeMap.getSingleton()
                .getMimeTypeFromExtension(file.extension.lowercase())
                ?: "*/*"
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            startActivity(intent)
            true
        } catch (_: Exception) {
            false
        }
    }

    private fun openLocalFolder(path: String): Boolean {
        val dir = File(path).let { if (it.isFile) it.parentFile ?: it else it }
        val extRoot = Environment.getExternalStorageDirectory().absolutePath
        if (dir.absolutePath.startsWith(extRoot)) {
            val rel = dir.absolutePath.removePrefix(extRoot).trimStart('/')
            val docId = if (rel.isEmpty()) "primary:" else "primary:$rel"
            try {
                val uri = DocumentsContract.buildDocumentUri(
                    "com.android.externalstorage.documents",
                    docId
                )
                val intent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(uri, DocumentsContract.Document.MIME_TYPE_DIR)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                startActivity(intent)
                return true
            } catch (_: Exception) {
                // Fall through to Downloads app on ROMs without a DocumentsUI folder handler.
            }
        }
        return try {
            val intent = Intent(DownloadManager.ACTION_VIEW_DOWNLOADS).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            startActivity(intent)
            true
        } catch (_: Exception) {
            false
        }
    }

    private fun readDeviceName(context: Context): String {
        val candidates = listOfNotNull(
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N_MR1) {
                    Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
                } else {
                    null
                }
            } catch (_: Exception) {
                null
            },
            try {
                Settings.System.getString(context.contentResolver, "device_name")
            } catch (_: Exception) {
                null
            },
            try {
                Settings.Secure.getString(context.contentResolver, "bluetooth_name")
            } catch (_: Exception) {
                null
            },
        )
        for (c in candidates) {
            val trimmed = c.trim()
            if (trimmed.isNotEmpty() && !trimmed.equals("localhost", ignoreCase = true)) {
                return trimmed
            }
        }
        val manufacturer = Build.MANUFACTURER.orEmpty().trim()
        val model = Build.MODEL.orEmpty().trim()
        if (model.isNotEmpty()) {
            return if (manufacturer.isNotEmpty() &&
                !model.startsWith(manufacturer, ignoreCase = true)
            ) {
                "$manufacturer $model"
            } else {
                model
            }
        }
        return "rlsend-android"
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

        if (DocumentsContract.isTreeUri(uri) &&
            uri.authority == "com.android.externalstorage.documents"
        ) {
            val treeId = DocumentsContract.getTreeDocumentId(uri)
            val parts = treeId.split(":", limit = 2)
            if (parts.size == 2) {
                val vol = parts[0]
                val rel = parts[1].trimStart('/')
                val candidate = if (vol.equals("primary", ignoreCase = true)) {
                    if (rel.isEmpty()) {
                        Environment.getExternalStorageDirectory().absolutePath
                    } else {
                        "${Environment.getExternalStorageDirectory()}/$rel"
                    }
                } else {
                    if (rel.isEmpty()) "/storage/$vol" else "/storage/$vol/$rel"
                }
                val dir = File(candidate)
                if (dir.exists() && dir.isDirectory) return dir.absolutePath
            }
            return null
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
