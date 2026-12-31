import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:io';

import 'api.dart' as api;

typedef _AllocNative = ffi.Pointer<ffi.Uint8> Function(ffi.Size len);
typedef _AllocDart = ffi.Pointer<ffi.Uint8> Function(int len);

typedef _FreeNative = ffi.Void Function(ffi.Pointer<ffi.Uint8> ptr, ffi.Size len);
typedef _FreeDart = void Function(ffi.Pointer<ffi.Uint8> ptr, int len);

typedef _CancelItemNative = ffi.Int32 Function(ffi.Pointer<ffi.Uint8> ptr);
typedef _CancelItemDart = int Function(ffi.Pointer<ffi.Uint8> ptr);

typedef _RefreshDiscoveryNative = ffi.Int32 Function();
typedef _RefreshDiscoveryDart = int Function();

typedef _SetDirPausedNative = ffi.Int32 Function(ffi.Int32 isSend, ffi.Int32 paused);
typedef _SetDirPausedDart = int Function(int isSend, int paused);

typedef _CancelDirNative = ffi.Int32 Function(ffi.Int32 isSend);
typedef _CancelDirDart = int Function(int isSend);

typedef _SetNextExcludesNative = ffi.Int32 Function(ffi.Pointer<ffi.Uint8> ptr);
typedef _SetNextExcludesDart = int Function(ffi.Pointer<ffi.Uint8> ptr);

typedef _SetStripExifNative = ffi.Int32 Function(ffi.Int32 enabled);
typedef _SetStripExifDart = int Function(int enabled);

typedef _GetStripExifNative = ffi.Int32 Function();
typedef _GetStripExifDart = int Function();

typedef _RecvCompletedSeqNative = ffi.Uint64 Function();
typedef _RecvCompletedSeqDart = int Function();

typedef _LastReceivedPathNative = ffi.Pointer<ffi.Uint8> Function(
  ffi.Pointer<ffi.Size> outLen,
);
typedef _LastReceivedPathDart = ffi.Pointer<ffi.Uint8> Function(
  ffi.Pointer<ffi.Size> outLen,
);

typedef _ProgressJsonNative = ffi.Pointer<ffi.Uint8> Function(
  ffi.Int32 isSend,
  ffi.Pointer<ffi.Size> outLen,
);
typedef _ProgressJsonDart = ffi.Pointer<ffi.Uint8> Function(
  int isSend,
  ffi.Pointer<ffi.Size> outLen,
);

class _NativeCancelBridge {
  _NativeCancelBridge._(
    this._alloc,
    this._free,
    this._cancelItem,
    this._refreshDiscovery,
    this._setDirPaused,
    this._cancelDir,
    this._progressJson,
    this._setNextExcludes,
    this._setStripExif,
    this._getStripExif,
    this._recvCompletedSeq,
    this._lastReceivedPath,
  );

  final _AllocDart _alloc;
  final _FreeDart _free;
  final _CancelItemDart _cancelItem;
  final _RefreshDiscoveryDart _refreshDiscovery;
  final _SetDirPausedDart _setDirPaused;
  final _CancelDirDart _cancelDir;
  final _ProgressJsonDart _progressJson;
  final _SetNextExcludesDart _setNextExcludes;
  final _SetStripExifDart _setStripExif;
  final _GetStripExifDart _getStripExif;
  final _RecvCompletedSeqDart _recvCompletedSeq;
  final _LastReceivedPathDart _lastReceivedPath;

  static _NativeCancelBridge? _cached;
  static bool _failed = false;

  static _NativeCancelBridge? load() {
    if (_cached != null) return _cached;
    if (_failed) return null;
    try {
      final lib = Platform.isWindows
          ? ffi.DynamicLibrary.open('rlsend_ffi.dll')
          : (Platform.isAndroid || Platform.isLinux)
              ? ffi.DynamicLibrary.open('librlsend_ffi.so')
              : ffi.DynamicLibrary.process();
      final alloc = lib.lookupFunction<_AllocNative, _AllocDart>('rlsend_alloc');
      final free = lib.lookupFunction<_FreeNative, _FreeDart>('rlsend_free');
      final cancel = lib
          .lookupFunction<_CancelItemNative, _CancelItemDart>('rlsend_cancel_item');
      final refresh = lib
          .lookupFunction<_RefreshDiscoveryNative, _RefreshDiscoveryDart>(
        'rlsend_refresh_discovery',
      );
      final setDirPaused = lib.lookupFunction<_SetDirPausedNative, _SetDirPausedDart>(
        'rlsend_set_direction_paused',
      );
      final cancelDir = lib.lookupFunction<_CancelDirNative, _CancelDirDart>(
        'rlsend_cancel_direction',
      );
      final progressJson = lib.lookupFunction<_ProgressJsonNative, _ProgressJsonDart>(
        'rlsend_progress_json',
      );
      final setNextExcludes =
          lib.lookupFunction<_SetNextExcludesNative, _SetNextExcludesDart>(
        'rlsend_set_next_excludes',
      );
      final setStripExif =
          lib.lookupFunction<_SetStripExifNative, _SetStripExifDart>(
        'rlsend_set_strip_exif',
      );
      final getStripExif =
          lib.lookupFunction<_GetStripExifNative, _GetStripExifDart>(
        'rlsend_get_strip_exif',
      );
      final recvCompletedSeq =
          lib.lookupFunction<_RecvCompletedSeqNative, _RecvCompletedSeqDart>(
        'rlsend_recv_completed_seq',
      );
      final lastReceivedPath =
          lib.lookupFunction<_LastReceivedPathNative, _LastReceivedPathDart>(
        'rlsend_last_received_path',
      );
      _cached = _NativeCancelBridge._(
        alloc,
        free,
        cancel,
        refresh,
        setDirPaused,
        cancelDir,
        progressJson,
        setNextExcludes,
        setStripExif,
        getStripExif,
        recvCompletedSeq,
        lastReceivedPath,
      );
      return _cached;
    } catch (_) {
      _failed = true;
      return null;
    }
  }

  bool cancelPrefix(String prefix) {
    final bytes = utf8.encode(prefix);
    final len = bytes.length + 1;
    final ptr = _alloc(len);
    if (ptr == ffi.nullptr) return false;
    try {
      final list = ptr.asTypedList(len);
      list.setRange(0, bytes.length, bytes);
      list[bytes.length] = 0;
      return _cancelItem(ptr) == 1;
    } finally {
      _free(ptr, len);
    }
  }

  bool refreshDiscovery() => _refreshDiscovery() == 1;

  bool setDirectionPaused(bool isSend, bool paused) =>
      _setDirPaused(isSend ? 1 : 0, paused ? 1 : 0) == 1;

  bool setNextExcludes(List<String> paths) {
    if (paths.isEmpty) {
      return _setNextExcludes(ffi.nullptr) == 1;
    }
    final bytes = utf8.encode(paths.join('\n'));
    final len = bytes.length + 1;
    final ptr = _alloc(len);
    if (ptr == ffi.nullptr) return false;
    try {
      final list = ptr.asTypedList(len);
      list.setRange(0, bytes.length, bytes);
      list[bytes.length] = 0;
      return _setNextExcludes(ptr) == 1;
    } finally {
      _free(ptr, len);
    }
  }

  bool setStripExif(bool enabled) => _setStripExif(enabled ? 1 : 0) == 1;

  bool getStripExif() => _getStripExif() == 1;

  int recvCompletedSeq() => _recvCompletedSeq();

  String? lastReceivedPath() {
    final lenPtr = _alloc(ffi.sizeOf<ffi.Size>()).cast<ffi.Size>();
    if (lenPtr == ffi.nullptr) return null;
    try {
      final ptr = _lastReceivedPath(lenPtr);
      if (ptr == ffi.nullptr) return null;
      final len = lenPtr.value;
      try {
        return utf8.decode(ptr.asTypedList(len));
      } finally {
        _free(ptr, len);
      }
    } finally {
      _free(lenPtr.cast<ffi.Uint8>(), ffi.sizeOf<ffi.Size>());
    }
  }

  bool cancelDirection(bool isSend) => _cancelDir(isSend ? 1 : 0) == 1;

  api.ProgressView? getDirectionProgress(bool isSend) {
    final lenPtr = _alloc(ffi.sizeOf<ffi.Size>()).cast<ffi.Size>();
    if (lenPtr == ffi.nullptr) return null;
    try {
      final ptr = _progressJson(isSend ? 1 : 0, lenPtr);
      if (ptr == ffi.nullptr) return null;
      final len = lenPtr.value;
      try {
        final raw = utf8.decode(ptr.asTypedList(len));
        final map = jsonDecode(raw) as Map<String, dynamic>;
        final files = (map['files'] as List<dynamic>? ?? const [])
            .map((e) {
              final f = e as Map<String, dynamic>;
              return api.FileProgressView(
                relPath: f['relPath'] as String? ?? '',
                doneBytes: BigInt.from((f['doneBytes'] as num?)?.toInt() ?? 0),
                totalBytes: BigInt.from((f['totalBytes'] as num?)?.toInt() ?? 0),
                completed: f['completed'] as bool? ?? false,
              );
            })
            .toList();
        return api.ProgressView(
          direction: map['direction'] as String? ?? (isSend ? 'send' : 'receive'),
          peerName: map['peerName'] as String? ?? '',
          doneBytes: BigInt.from((map['doneBytes'] as num?)?.toInt() ?? 0),
          totalBytes: BigInt.from((map['totalBytes'] as num?)?.toInt() ?? 0),
          doneFiles: (map['doneFiles'] as num?)?.toInt() ?? 0,
          totalFiles: (map['totalFiles'] as num?)?.toInt() ?? 0,
          bytesPerSec: BigInt.from((map['bytesPerSec'] as num?)?.toInt() ?? 0),
          etaSecs: map['etaSecs'] == null
              ? null
              : BigInt.from((map['etaSecs'] as num).toInt()),
          paused: map['paused'] as bool? ?? false,
          files: files,
        );
      } finally {
        _free(ptr, len);
      }
    } finally {
      _free(lenPtr.cast<ffi.Uint8>(), ffi.sizeOf<ffi.Size>());
    }
  }
}

/// Pauses or resumes a specific transfer direction without affecting the other.
bool setTransferPaused({required bool isSend, required bool paused}) {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return false;
  return bridge.setDirectionPaused(isSend, paused);
}

/// Cancels a specific transfer direction without affecting the other.
bool cancelTransferDirection({required bool isSend}) {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return false;
  return bridge.cancelDirection(isSend);
}

/// Configures excluded nested file paths for the next `sendPaths` call so partially
/// selected folders preserve their nested subfolder structure.
bool setNextSendExcludes(List<String> paths) {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return false;
  return bridge.setNextExcludes(paths);
}

/// Enables or disables stripping EXIF/metadata from images and videos before sending.
bool setStripExifEnabled(bool enabled) {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return false;
  return bridge.setStripExif(enabled);
}

/// Returns whether EXIF/metadata stripping is enabled in the engine.
bool getStripExifEnabled() {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return false;
  return bridge.getStripExif();
}

/// Monotonic counter incremented every time a receive transfer completes (even identical files).
int getReceiveCompletedSeq() {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return 0;
  return bridge.recvCompletedSeq();
}

/// Returns the exact path of the first file saved by the most recent completed receive.
String? getLastReceivedPath() {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return null;
  return bridge.lastReceivedPath();
}

/// Reads the live progress snapshot for a specific direction (`send` or `receive`).
api.ProgressView? getDirectionProgress({required bool isSend}) {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return null;
  return bridge.getDirectionProgress(isSend);
}

/// Cancels a single file or folder prefix during an active send transfer
/// using the lightweight C-ABI export in `rlsend_ffi`.
/// Returns `true` when the active Rust transfer control was notified.
bool cancelTransferItem(String relPrefix) {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return false;
  return bridge.cancelPrefix(relPrefix);
}

/// Immediately triggers an active LAN discovery probe across all interfaces.
/// Returns `true` when the discovery engine was notified.
bool refreshNearbyDevices() {
  final bridge = _NativeCancelBridge.load();
  if (bridge == null) return false;
  return bridge.refreshDiscovery();
}
