import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:io';

typedef _AllocNative = ffi.Pointer<ffi.Uint8> Function(ffi.Size len);
typedef _AllocDart = ffi.Pointer<ffi.Uint8> Function(int len);

typedef _FreeNative = ffi.Void Function(ffi.Pointer<ffi.Uint8> ptr, ffi.Size len);
typedef _FreeDart = void Function(ffi.Pointer<ffi.Uint8> ptr, int len);

typedef _CancelItemNative = ffi.Int32 Function(ffi.Pointer<ffi.Uint8> ptr);
typedef _CancelItemDart = int Function(ffi.Pointer<ffi.Uint8> ptr);

typedef _RefreshDiscoveryNative = ffi.Int32 Function();
typedef _RefreshDiscoveryDart = int Function();

class _NativeCancelBridge {
  _NativeCancelBridge._(
    this._alloc,
    this._free,
    this._cancelItem,
    this._refreshDiscovery,
  );

  final _AllocDart _alloc;
  final _FreeDart _free;
  final _CancelItemDart _cancelItem;
  final _RefreshDiscoveryDart _refreshDiscovery;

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
      _cached = _NativeCancelBridge._(alloc, free, cancel, refresh);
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
