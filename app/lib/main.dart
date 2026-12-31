import 'dart:async';
import 'dart:io';

import 'package:android_file_picker/android_file_picker.dart';
import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:path_provider/path_provider.dart';

import 'src/rust/api.dart' as api;
import 'src/rust/cancel_item.dart';
import 'src/rust/frb_generated.dart';
import 'src/ui/receive_tab.dart';
import 'src/ui/send_tab.dart';
import 'src/ui/settings_tab.dart';
import 'src/ui/status_banner.dart';
import 'src/ui/theme.dart';
import 'src/ui/transfer_progress_panel.dart';

const int _defaultPort = 41234;
const String _androidPublicDownloads = '/storage/emulated/0/Download/rlsend';
const MethodChannel _storageChannel = MethodChannel('com.rlsend/storage');
const Duration _activePollInterval = Duration(milliseconds: 250);
const Duration _idlePollInterval = Duration(milliseconds: 1500);

ExternalLibrary _openRustLib() {
  if (Platform.isWindows) return ExternalLibrary.open('rlsend_ffi.dll');
  if (Platform.isAndroid || Platform.isLinux) {
    return ExternalLibrary.open('librlsend_ffi.so');
  }
  return ExternalLibrary.process(iKnowHowToUseIt: true);
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  Object? bootError;
  try {
    await RustLib.init(externalLibrary: _openRustLib());
  } catch (e) {
    bootError = e;
  }
  runApp(RlsendApp(bootError: bootError));
}

class ReceiveCompleteDialog extends StatelessWidget {
  const ReceiveCompleteDialog({
    super.key,
    required this.message,
    required this.outDir,
    required this.onOpen,
    required this.onShowInFolder,
    required this.onClose,
  });

  final String message;
  final String outDir;
  final VoidCallback onOpen;
  final VoidCallback onShowInFolder;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Transfer complete'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(message),
          const SizedBox(height: 6),
          Text(
            outDir,
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ],
      ),
      actions: [
        TextButton(
          onPressed: onClose,
          child: const Text('Close'),
        ),
        OutlinedButton.icon(
          onPressed: onShowInFolder,
          icon: const Icon(Icons.folder_open_rounded, size: 17),
          label: const Text('Show in folder'),
        ),
        FilledButton.icon(
          onPressed: onOpen,
          icon: const Icon(Icons.file_open_rounded, size: 17),
          label: const Text('Open'),
        ),
      ],
    );
  }
}

class RlsendApp extends StatelessWidget {
  const RlsendApp({super.key, this.bootError});
  final Object? bootError;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'rlsend',
      debugShowCheckedModeBanner: false,
      theme: buildRlsendTheme(Brightness.light),
      darkTheme: buildRlsendTheme(Brightness.dark),
      home: HomePage(bootError: bootError),
    );
  }
}

class HomePage extends StatefulWidget {
  const HomePage({super.key, this.bootError});
  final Object? bootError;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> with WidgetsBindingObserver {
  int _tab = 0;
  Timer? _poll;
  bool _disposed = false;
  api.EngineSnapshot? _snap;
  api.ProgressView? _sendProgress;
  api.ProgressView? _recvProgress;
  String? _error;
  bool _dragging = false;
  bool _hasAllFilesAccess = true;

  final List<String> _selectedPaths = [];
  final Set<String> _selectedFolders = {};
  final Map<String, bool> _isDirCache = {};
  final Map<String, List<String>> _folderFilesCache = {};
  final Set<String> _expandedFolders = {};
  final Set<String> _excludedPaths = {};
  int _scanningCount = 0;
  final Set<String> _cancelledItemKeys = {};
  bool _hadActiveProgress = false;
  List<String> _lastReceiveFiles = const [];
  int _lastRecvSeq = 0;
  bool _receiveDialogOpen = false;
  bool _refreshInFlight = false;
  bool _refreshingPeers = false;

  // Unified in-app notification state (fades out after delay; sending stays visible until done).
  String? _notifText;
  NotificationTone _notifTone = NotificationTone.info;
  bool _notifVisible = false;
  bool _notifPersistent = false;
  Timer? _notifTimer;
  String? _lastSeenStatus;
  String? _lastSeenError;

  // Throttle Android system notification updates.
  String? _lastSysNotifKey;
  DateTime _lastSysNotifAt = DateTime.fromMillisecondsSinceEpoch(0);

  final ScrollController _selectedScrollCtrl = ScrollController();
  final _targetCtrl = TextEditingController();
  final _textCtrl = TextEditingController();
  final _nameCtrl = TextEditingController();
  final _outDirCtrl = TextEditingController();
  final _maxKbpsCtrl = TextEditingController(text: '0');

  String _conflict = 'rename';
  int _streams = 4;
  bool _compress = true;
  bool _stripExif = false;
  bool _settingsLoaded = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    if (widget.bootError != null) {
      _error = 'Failed to load native Rust library: ${widget.bootError}';
      return;
    }
    _bootEngine();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed && Platform.isAndroid) {
      _syncAndroidStorageAccess();
    }
  }

  Future<bool> _checkAllFilesAccess() async {
    if (!Platform.isAndroid) return true;
    try {
      return await _storageChannel.invokeMethod<bool>('hasAllFilesAccess') ??
          false;
    } catch (_) {
      return false;
    }
  }

  Future<void> _syncAndroidStorageAccess() async {
    final granted = await _checkAllFilesAccess();
    if (!mounted) return;
    setState(() => _hasAllFilesAccess = granted);
    final snap = _snap;
    if (granted &&
        _settingsLoaded &&
        snap != null &&
        snap.ready &&
        snap.settings.outDir.contains('/Android/data/')) {
      _outDirCtrl.text = _androidPublicDownloads;
      await _saveSettings();
    }
  }

  Future<void> _bootEngine() async {
    try {
      final support = await getApplicationSupportDirectory();
      final downloads = await getDownloadsDirectory() ?? support;
      final configDir = '${support.path}${Platform.pathSeparator}rlsend';
      final hasAccess = await _checkAllFilesAccess();
      final outDir = (Platform.isAndroid && hasAccess)
          ? _androidPublicDownloads
          : '${downloads.path}${Platform.pathSeparator}rlsend';
      if (mounted) setState(() => _hasAllFilesAccess = hasAccess);
      String? androidName;
      if (Platform.isAndroid) {
        try {
          final fetched =
              await _storageChannel.invokeMethod<String>('getDeviceName');
          if (fetched != null && fetched.trim().isNotEmpty) {
            androidName = fetched.trim();
          }
        } catch (_) {}
      }
      final rawHost = Platform.localHostname;
      final name = androidName ??
          (rawHost.isNotEmpty && rawHost.toLowerCase() != 'localhost'
              ? rawHost
              : 'rlsend-${Platform.operatingSystem}');
      final snap = await api.initEngine(
        configDir: configDir,
        deviceName: name,
        outDir: outDir,
        port: _defaultPort,
      );
      _applySnapshot(snap);
      _scheduleNextPoll();
    } catch (e) {
      setState(() => _error = 'Engine init failed: $e');
    }
  }

  void _scheduleNextPoll() {
    if (_disposed) return;
    _poll?.cancel();
    final snap = _snap;
    final busy = (snap != null && snap.incomingOffers.isNotEmpty) ||
        _sendProgress != null ||
        _recvProgress != null ||
        (snap?.progress != null);
    _poll = Timer(busy ? _activePollInterval : _idlePollInterval, () async {
      await _refresh();
      _scheduleNextPoll();
    });
  }

  Future<void> _refresh() async {
    if (_refreshInFlight) return;
    _refreshInFlight = true;
    try {
      final snap = await api.getSnapshot();
      if (!mounted) return;
      _applySnapshot(snap);
    } catch (_) {
    } finally {
      _refreshInFlight = false;
    }
  }

  void _showNotification(
    String rawText, {
    NotificationTone? tone,
    bool persistent = false,
  }) {
    final text = humanizeStatusMessage(rawText);
    final resolvedTone = tone ?? toneForStatus(text, isActive: persistent);
    _notifTimer?.cancel();
    _notifText = text;
    _notifTone = resolvedTone;
    _notifPersistent = persistent;
    _notifVisible = true;
    if (!persistent) {
      final delay = resolvedTone == NotificationTone.error
          ? const Duration(seconds: 8)
          : const Duration(milliseconds: 4500);
      _notifTimer = Timer(delay, () {
        if (!mounted) return;
        setState(() => _notifVisible = false);
      });
    }
  }

  void _dismissNotification() {
    _notifTimer?.cancel();
    setState(() {
      _notifVisible = false;
      _notifPersistent = false;
    });
  }

  void _syncAndroidTransferNotification(
    api.EngineSnapshot snap, {
    required bool justFinished,
  }) {
    if (!Platform.isAndroid) return;
    final p = _sendProgress ?? _recvProgress ?? snap.progress;
    if (p != null) {
      final isSend = p.direction == 'send';
      final total = p.totalBytes.toDouble();
      final done = p.doneBytes.toDouble();
      final pct = total > 0 ? ((done / total).clamp(0.0, 1.0) * 100).round() : 0;
      final eta = formatEta(
        p.etaSecs?.toInt(),
        paused: p.paused,
        completed: p.totalFiles > 0 && p.doneFiles >= p.totalFiles,
      );
      final title = p.paused
          ? (isSend
              ? 'Paused sending to ${p.peerName}'
              : 'Paused receiving from ${p.peerName}')
          : (isSend
              ? 'Sending to ${p.peerName}'
              : 'Receiving from ${p.peerName}');
      final body =
          '$pct% · ${p.doneFiles}/${p.totalFiles} files · ${formatBytes(done)} / ${formatBytes(total)} · $eta';
      final key =
          '${p.direction}|${p.paused}|$pct|${p.doneFiles}/${p.totalFiles}';
      final now = DateTime.now();
      final elapsedMs = now.difference(_lastSysNotifAt).inMilliseconds;
      if (key == _lastSysNotifKey && elapsedMs < 1500) return;
      if (elapsedMs < 350 && !p.paused && pct < 100) return;
      _lastSysNotifKey = key;
      _lastSysNotifAt = now;
      _storageChannel.invokeMethod('updateTransferNotification', {
        'title': title,
        'body': body,
        'progress': pct,
        'indeterminate': total <= 0,
        'ongoing': true,
        'isSend': isSend,
        'completed': false,
      }).catchError((_) {});
      return;
    }

    if (justFinished) {
      _lastSysNotifKey = null;
      _lastSysNotifAt = DateTime.now();
      final hasErr = snap.lastError != null;
      final body = hasErr
          ? humanizeStatusMessage(snap.lastError!)
          : (snap.lastStatus != null
              ? humanizeStatusMessage(snap.lastStatus!)
              : 'Transfer finished');
      _storageChannel.invokeMethod('updateTransferNotification', {
        'title': hasErr ? 'Transfer failed' : 'Transfer complete',
        'body': body,
        'progress': 0,
        'indeterminate': false,
        'ongoing': false,
        'isSend': false,
        'completed': !hasErr,
      }).catchError((_) {});
    }
  }

  void _applySnapshot(api.EngineSnapshot snap) {
    final prevSendProgress = _sendProgress;
    final nextSendProgress = getDirectionProgress(isSend: true) ??
        (snap.progress?.direction == 'send' ? snap.progress : null);
    final nextRecvProgress = getDirectionProgress(isSend: false) ??
        (snap.progress?.direction == 'receive' ? snap.progress : null);
    final hasProgress = nextSendProgress != null || nextRecvProgress != null;
    final justFinished = _hadActiveProgress && !hasProgress;
    final isActiveSend = nextSendProgress != null;
    final statusChanged =
        snap.lastStatus != null && snap.lastStatus != _lastSeenStatus;
    final errorChanged =
        snap.lastError != null && snap.lastError != _lastSeenError;
    if (nextRecvProgress != null) {
      _lastReceiveFiles = nextRecvProgress.files.map((f) => f.relPath).toList();
    }
    final recvSeq = getReceiveCompletedSeq();
    final seqAdvanced = recvSeq > _lastRecvSeq;
    final lastSavedPath = seqAdvanced ? getLastReceivedPath() : null;
    if (seqAdvanced) {
      _lastRecvSeq = recvSeq;
    }
    final receiveCompleted = seqAdvanced ||
        (statusChanged &&
            !errorChanged &&
            RegExp(r'^Received \d+ file\(s\)').hasMatch(snap.lastStatus!));
    final completedReceiveFiles =
        receiveCompleted ? List<String>.of(_lastReceiveFiles) : const <String>[];
    if (receiveCompleted) {
      _lastReceiveFiles = const [];
    }

    setState(() {
      if (justFinished) {
        _cancelledItemKeys.clear();
      }
      _hadActiveProgress = hasProgress;
      _snap = snap;
      _sendProgress = nextSendProgress;
      _recvProgress = nextRecvProgress;
      if (!_settingsLoaded && snap.ready) {
        _nameCtrl.text = snap.settings.deviceName;
        _outDirCtrl.text = snap.settings.outDir;
        _conflict = snap.settings.conflict;
        _streams = snap.settings.streams;
        _compress = snap.settings.compress;
        _maxKbpsCtrl.text = snap.settings.maxKbps.toString();
        _settingsLoaded = true;
      }

      if (errorChanged) {
        _lastSeenError = snap.lastError;
        _showNotification(snap.lastError!, tone: NotificationTone.error);
      } else if (statusChanged) {
        _lastSeenStatus = snap.lastStatus;
        final lower = snap.lastStatus!.toLowerCase();
        final keepOpen =
            isActiveSend || (hasProgress && lower.startsWith('sending '));
        _showNotification(snap.lastStatus!, persistent: keepOpen);
      } else if (justFinished && _notifPersistent) {
        _showNotification(
          snap.lastStatus ?? 'Transfer complete',
          tone: snap.lastError != null
              ? NotificationTone.error
              : NotificationTone.success,
        );
      } else if (prevSendProgress == null && nextSendProgress != null) {
        _showNotification(
          'Sending ${nextSendProgress.totalFiles} item(s) to ${nextSendProgress.peerName}...',
          tone: NotificationTone.active,
          persistent: true,
        );
      }
    });

    _syncAndroidTransferNotification(snap, justFinished: justFinished);
    if (receiveCompleted && !_receiveDialogOpen) {
      _showReceiveCompletedDialog(
        message: humanizeStatusMessage(snap.lastStatus ?? 'Transfer complete'),
        outDir: snap.settings.outDir,
        relPaths: completedReceiveFiles,
        savedPath: lastSavedPath,
      );
    }
  }

  String _joinOutPath(String outDir, String relPath) {
    final cleanRel = relPath.replaceAll('/', Platform.pathSeparator);
    final sep = outDir.endsWith(Platform.pathSeparator) ? '' : Platform.pathSeparator;
    return '$outDir$sep$cleanRel';
  }

  String? _resolveFileToOpen(
    String outDir,
    List<String> relPaths, {
    String? savedPath,
  }) {
    if (savedPath != null &&
        savedPath.isNotEmpty &&
        File(savedPath).existsSync()) {
      return savedPath;
    }
    if (relPaths.isNotEmpty) {
      final candidate = _joinOutPath(outDir, relPaths.first);
      if (File(candidate).existsSync()) return candidate;
    }
    try {
      final dir = Directory(outDir);
      if (!dir.existsSync()) return null;
      File? newest;
      DateTime? newestAt;
      for (final entity in dir.listSync(recursive: true, followLinks: false)) {
        if (entity is! File) continue;
        final path = entity.path;
        if (path.endsWith('.rlsend.part') || path.endsWith('.rlsend.state')) {
          continue;
        }
        final modified = entity.statSync().modified;
        if (newestAt == null || modified.isAfter(newestAt)) {
          newest = entity;
          newestAt = modified;
        }
      }
      return newest?.path;
    } catch (_) {
      return null;
    }
  }

  Future<void> _openReceivedTarget(
    String outDir,
    List<String> relPaths, {
    String? savedPath,
  }) async {
    final fileTarget =
        _resolveFileToOpen(outDir, relPaths, savedPath: savedPath);
    final target = fileTarget ?? outDir;
    try {
      if (Platform.isAndroid) {
        final method = fileTarget != null ? 'openFile' : 'openFolder';
        final ok = await _storageChannel.invokeMethod<bool>(method, {'path': target}) ?? false;
        if (!ok) _snack('Saved to $outDir');
        return;
      }
      if (Platform.isWindows) {
        if (fileTarget != null) {
          await Process.run(
            'powershell.exe',
            [
              '-NoProfile',
              '-NonInteractive',
              '-WindowStyle',
              'Hidden',
              '-Command',
              r'Start-Process -FilePath $env:RLSEND_OPEN',
            ],
            environment: {'RLSEND_OPEN': fileTarget},
          );
        } else {
          await Process.run('explorer.exe', [outDir]);
        }
      } else if (Platform.isMacOS) {
        await Process.run('open', [target]);
      } else {
        await Process.run('xdg-open', [target]);
      }
    } catch (e) {
      _snack('Could not open: $e', tone: NotificationTone.error);
    }
  }

  Future<void> _showInFolder(
    String outDir,
    List<String> relPaths, {
    String? savedPath,
  }) async {
    final singleFile = (savedPath != null && savedPath.isNotEmpty)
        ? savedPath
        : (relPaths.length == 1 ? _joinOutPath(outDir, relPaths.first) : null);
    try {
      if (Platform.isAndroid) {
        final ok = await _storageChannel.invokeMethod<bool>('openFolder', {'path': outDir}) ?? false;
        if (!ok) _snack('Saved to $outDir');
        return;
      }
      if (Platform.isWindows) {
        if (singleFile != null && File(singleFile).existsSync()) {
          await Process.run('explorer.exe', ['/select,', singleFile]);
        } else {
          await Process.run('explorer.exe', [outDir]);
        }
      } else if (Platform.isMacOS) {
        if (singleFile != null && File(singleFile).existsSync()) {
          await Process.run('open', ['-R', singleFile]);
        } else {
          await Process.run('open', [outDir]);
        }
      } else {
        await Process.run('xdg-open', [outDir]);
      }
    } catch (e) {
      _snack('Could not open folder: $e', tone: NotificationTone.error);
    }
  }

  Future<void> _showReceiveCompletedDialog({
    required String message,
    required String outDir,
    required List<String> relPaths,
    String? savedPath,
  }) async {
    _receiveDialogOpen = true;
    try {
      await showDialog<void>(
        context: context,
        builder: (ctx) => ReceiveCompleteDialog(
          message: message,
          outDir: outDir,
          onOpen: () {
            Navigator.pop(ctx);
            _openReceivedTarget(outDir, relPaths, savedPath: savedPath);
          },
          onShowInFolder: () {
            Navigator.pop(ctx);
            _showInFolder(outDir, relPaths, savedPath: savedPath);
          },
          onClose: () => Navigator.pop(ctx),
        ),
      );
    } finally {
      _receiveDialogOpen = false;
    }
  }

  @override
  void dispose() {
    _disposed = true;
    WidgetsBinding.instance.removeObserver(this);
    _poll?.cancel();
    _notifTimer?.cancel();
    _selectedScrollCtrl.dispose();
    _targetCtrl.dispose();
    _textCtrl.dispose();
    _nameCtrl.dispose();
    _outDirCtrl.dispose();
    _maxKbpsCtrl.dispose();
    super.dispose();
  }

  void _snack(String msg, {NotificationTone? tone, bool persistent = false}) {
    if (!mounted) return;
    setState(() => _showNotification(msg, tone: tone, persistent: persistent));
  }

  bool _isFolderPath(String path) {
    if (_selectedFolders.contains(path)) return true;
    final cached = _isDirCache[path];
    if (cached != null) return cached;
    try {
      final isDir = FileSystemEntity.isDirectorySync(path);
      _isDirCache[path] = isDir;
      return isDir;
    } catch (_) {
      return false;
    }
  }

  String _basename(String path) {
    final normalized = path.replaceAll('\\', '/');
    final trimmed = normalized.endsWith('/') && normalized.length > 1
        ? normalized.substring(0, normalized.length - 1)
        : normalized;
    final idx = trimmed.lastIndexOf('/');
    return idx >= 0 ? trimmed.substring(idx + 1) : trimmed;
  }

  String _itemKeyForPath(String path) {
    final name = _basename(path);
    return _isFolderPath(path) ? 'dir:$name' : 'file:$name';
  }

  Future<void> _refreshNearbyDevices() async {
    if (_refreshingPeers) return;
    setState(() => _refreshingPeers = true);
    refreshNearbyDevices();
    await Future<void>.delayed(const Duration(milliseconds: 450));
    await _refresh();
    await Future<void>.delayed(const Duration(milliseconds: 450));
    await _refresh();
    if (mounted) setState(() => _refreshingPeers = false);
  }

  void _cancelSingleItem(TransferGroupItem item) {
    setState(() => _cancelledItemKeys.add(item.key));
    final ok = cancelTransferItem(item.name);
    if (!ok) {
      _snack('Could not notify transfer engine to cancel ${item.name}');
      return;
    }
    _snack('Cancelled ${item.name}');
  }

  Future<void> _pickFiles() async {
    final files = await FilePicker.pickFiles(
      androidOptions: Platform.isAndroid
          ? const FilePickerAndroidOptions(
              safOptions: AndroidSAFOptions(
                copyToCache: false,
                grant: AndroidSAFGrant.transient,
                persistGrant: false,
              ),
            )
          : const AndroidOptions(),
    );
    if (files.isEmpty) return;

    final resolved = <String>[];
    for (final f in files) {
      String? path = f.path;
      if ((path == null || path.isEmpty) && Platform.isAndroid) {
        try {
          path = await _storageChannel.invokeMethod<String>(
            'resolveContentUri',
            {'uri': f.uri.toString()},
          );
          if (path == null || path.isEmpty) {
            _snack('Importing ${f.name}...');
            path = await _storageChannel.invokeMethod<String>(
              'copyContentUriToCache',
              {'uri': f.uri.toString(), 'name': f.name},
            );
          }
        } catch (_) {}
      }
      if (path != null && path.isNotEmpty) {
        resolved.add(path);
      }
    }
    if (resolved.isEmpty || !mounted) return;
    setState(() {
      for (final p in resolved) {
        if (!_selectedPaths.contains(p)) {
          _selectedPaths.add(p);
          _isDirCache[p] = false;
        }
      }
    });
  }

  Future<void> _scanAndCacheFolder(String dir) async {
    setState(() => _scanningCount++);
    try {
      final d = Directory(dir);
      if (!await d.exists()) {
        if (!mounted) return;
        setState(() {
          _selectedPaths.remove(dir);
          _selectedFolders.remove(dir);
          _isDirCache.remove(dir);
          _folderFilesCache.remove(dir);
          _expandedFolders.remove(dir);
        });
        _snack('Folder not found: $dir', tone: NotificationTone.error);
        return;
      }
      final files = <String>[];
      await for (final entity in d.list(recursive: true, followLinks: false)) {
        if (entity is File) {
          files.add(entity.path);
        }
      }
      files.sort();
      if (!mounted || !_selectedPaths.contains(dir)) return;
      setState(() {
        _folderFilesCache[dir] = files;
      });
    } catch (e) {
      if (!mounted) return;
      _snack('Could not scan folder: $e', tone: NotificationTone.error);
    } finally {
      if (mounted) setState(() => _scanningCount--);
    }
  }

  void _toggleSelectPath(String path, bool selected) {
    setState(() {
      if (_isFolderPath(path)) {
        final nested = _folderFilesCache[path] ?? const [];
        if (selected) {
          _excludedPaths.remove(path);
          _excludedPaths.removeAll(nested);
        } else {
          _excludedPaths.add(path);
          _excludedPaths.addAll(nested);
        }
      } else {
        if (selected) {
          _excludedPaths.remove(path);
        } else {
          _excludedPaths.add(path);
        }
      }
    });
  }

  void _toggleSelectNestedFile(String folderPath, String filePath, bool selected) {
    setState(() {
      if (selected) {
        _excludedPaths.remove(filePath);
      } else {
        _excludedPaths.add(filePath);
      }
      final nested = _folderFilesCache[folderPath] ?? const [];
      if (nested.isNotEmpty && nested.every((f) => _excludedPaths.contains(f))) {
        _excludedPaths.add(folderPath);
      } else {
        _excludedPaths.remove(folderPath);
      }
    });
  }

  void _toggleExpandFolder(String path) {
    setState(() {
      if (!_expandedFolders.remove(path)) {
        _expandedFolders.add(path);
      }
    });
  }

  List<String> _buildPathsToSend() {
    final result = <String>[];
    for (final p in _selectedPaths) {
      if (_isFolderPath(p)) {
        final nested = _folderFilesCache[p];
        if (nested == null) {
          if (!_excludedPaths.contains(p)) result.add(p);
          continue;
        }
        final hasIncluded = nested.any((f) => !_excludedPaths.contains(f));
        if (hasIncluded) {
          // Always pass the folder root so nested relative paths are preserved on receive.
          result.add(p);
        }
      } else if (!_excludedPaths.contains(p)) {
        result.add(p);
      }
    }
    return result;
  }

  List<String> _buildExcludedNestedFiles() {
    final excluded = <String>[];
    for (final p in _selectedPaths) {
      if (!_isFolderPath(p)) continue;
      final nested = _folderFilesCache[p];
      if (nested == null) continue;
      final hasIncluded = nested.any((f) => !_excludedPaths.contains(f));
      if (!hasIncluded) continue;
      for (final f in nested) {
        if (_excludedPaths.contains(f)) excluded.add(f);
      }
    }
    return excluded;
  }

  Future<void> _pickFolder() async {
    final uri = await FilePicker.pickDirectory();
    if (uri == null) return;
    String? dir = uri.isScheme('file') ? uri.toFilePath() : uri.toString();
    if (Platform.isAndroid && !uri.isScheme('file')) {
      try {
        dir = await _storageChannel.invokeMethod<String>(
          'resolveContentUri',
          {'uri': uri.toString()},
        );
      } catch (_) {
        dir = null;
      }
      if (dir == null || dir.isEmpty) {
        _snack(
          'Could not access this folder. Grant "All files access" in Receive tab or pick a folder in internal storage.',
          tone: NotificationTone.error,
        );
        return;
      }
    }
    if (!mounted || _selectedPaths.contains(dir)) return;
    setState(() {
      _selectedPaths.add(dir!);
      _selectedFolders.add(dir);
      _isDirCache[dir] = true;
    });
    unawaited(_scanAndCacheFolder(dir));
  }

  Future<void> _sendTo(String target, {String? pinFp}) async {
    if (_scanningCount > 0) {
      _snack('Preparing folder(s), please wait...');
      return;
    }
    final pathsToSend = _buildPathsToSend();
    if (pathsToSend.isEmpty) {
      _snack(
        _selectedPaths.isEmpty
            ? 'Select or drop files/folders first.'
            : 'Select at least one file to send.',
      );
      return;
    }
    final trimmed = target.trim();
    if (trimmed.isEmpty) {
      final peers = _snap?.peers ?? const [];
      if (peers.length == 1) {
        final p = peers.first;
        target = '${p.ip}:${p.port}';
        pinFp = p.fingerprint;
      } else {
        _snack(
          peers.isEmpty
              ? 'No device detected yet. Enter a peer address or pairing URI.'
              : 'Multiple devices detected. Tap Send on one above.',
        );
        return;
      }
    }
    setState(() => _cancelledItemKeys.clear());
    try {
      setNextSendExcludes(_buildExcludedNestedFiles());
      await api.sendPaths(
        target: target.trim(),
        paths: pathsToSend,
        pinFp: pinFp,
      );
      _snack(
        'Sending ${pathsToSend.length} item(s)...',
        tone: NotificationTone.active,
        persistent: true,
      );
      await _refresh();
      _scheduleNextPoll();
    } catch (e) {
      _snack('Send error: $e', tone: NotificationTone.error);
    }
  }

  Future<void> _sendTextDialog(String target, {String? pinFp}) async {
    _textCtrl.clear();
    final text = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Send text snippet'),
        content: TextField(
          controller: _textCtrl,
          maxLines: 5,
          autofocus: true,
          decoration: const InputDecoration(
            hintText: 'Paste text or clipboard content...',
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, _textCtrl.text),
            child: const Text('Send'),
          ),
        ],
      ),
    );
    if (text == null || text.isEmpty) return;
    try {
      await api.sendTextMessage(target: target, text: text, pinFp: pinFp);
      _snack('Text sent');
      await _refresh();
    } catch (e) {
      _snack('Text send failed: $e', tone: NotificationTone.error);
    }
  }

  Future<void> _saveSettings() async {
    final maxKbps = BigInt.tryParse(_maxKbpsCtrl.text.trim()) ?? BigInt.zero;
    try {
      await api.updateSettings(
        deviceName: _nameCtrl.text.trim().isEmpty
            ? 'rlsend'
            : _nameCtrl.text.trim(),
        outDir: _outDirCtrl.text.trim(),
        conflict: _conflict,
        streams: _streams,
        compress: _compress,
        maxKbps: maxKbps,
      );
      _snack('Settings saved');
      await _refresh();
    } catch (e) {
      _snack('Failed to save settings: $e', tone: NotificationTone.error);
    }
  }

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final accent = RlsendColors.accent(brightness);
    final warning = RlsendColors.warningColor(brightness);
    final success = RlsendColors.successColor(brightness);
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final snap = _snap;
    final sendProgress = _sendProgress;
    final recvProgress = _recvProgress;
    final offerBadge = snap?.incomingOffers.length ?? 0;
    final activeReceive = recvProgress != null;
    final activeSend = sendProgress != null;

    final body = _error != null
        ? Center(
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Card(
                color: RlsendColors.softTint(
                  RlsendColors.dangerColor(brightness),
                  brightness,
                ),
                child: Padding(
                  padding: const EdgeInsets.all(20),
                  child: SelectableText(_error!),
                ),
              ),
            ),
          )
        : snap == null || !snap.ready
            ? const Center(child: CircularProgressIndicator())
            : switch (_tab) {
                0 => SendTab(
                    snap: snap,
                    progressOverride: sendProgress,
                    dragging: _dragging,
                    preparing: _scanningCount > 0,
                    refreshingPeers: _refreshingPeers,
                    selectedPaths: _selectedPaths,
                    folderFilesCache: _folderFilesCache,
                    expandedFolders: _expandedFolders,
                    excludedPaths: _excludedPaths,
                    selectedScrollCtrl: _selectedScrollCtrl,
                    targetCtrl: _targetCtrl,
                    cancelledItemKeys: _cancelledItemKeys,
                    isFolderPath: _isFolderPath,
                    basenameOf: _basename,
                    itemKeyForPath: _itemKeyForPath,
                    onDragEntered: () => setState(() => _dragging = true),
                    onDragExited: () => setState(() => _dragging = false),
                    onDropFiles: (paths) {
                      final addedFolders = <String>[];
                      setState(() {
                        _dragging = false;
                        for (final p in paths) {
                          if (!_selectedPaths.contains(p)) {
                            _selectedPaths.add(p);
                            if (_isFolderPath(p)) {
                              _selectedFolders.add(p);
                              addedFolders.add(p);
                            }
                          }
                        }
                      });
                      for (final dir in addedFolders) {
                        unawaited(_scanAndCacheFolder(dir));
                      }
                    },
                    onPickFiles: _pickFiles,
                    onPickFolder: _pickFolder,
                    onClearAll: () => setState(() {
                      _selectedPaths.clear();
                      _selectedFolders.clear();
                      _isDirCache.clear();
                      _folderFilesCache.clear();
                      _expandedFolders.clear();
                      _excludedPaths.clear();
                    }),
                    onRemovePath: (path) => setState(() {
                      final nested = _folderFilesCache.remove(path);
                      if (nested != null) _excludedPaths.removeAll(nested);
                      _selectedPaths.remove(path);
                      _selectedFolders.remove(path);
                      _isDirCache.remove(path);
                      _expandedFolders.remove(path);
                      _excludedPaths.remove(path);
                    }),
                    onToggleSelectPath: _toggleSelectPath,
                    onToggleSelectNestedFile: _toggleSelectNestedFile,
                    onToggleExpandFolder: _toggleExpandFolder,
                    onCancelItem: _cancelSingleItem,
                    onRefreshPeers: _refreshNearbyDevices,
                    onSendTo: _sendTo,
                    onSendText: _sendTextDialog,
                  ),
                1 => ReceiveTab(
                    snap: snap,
                    progressOverride: recvProgress,
                    hasAllFilesAccess: _hasAllFilesAccess,
                    nameCtrl: _nameCtrl,
                    outDirCtrl: _outDirCtrl,
                    conflict: _conflict,
                    onRequestAllFilesAccess: () =>
                        _storageChannel.invokeMethod('requestAllFilesAccess'),
                    onConflictChanged: (v) => setState(() => _conflict = v),
                    onSaveSettings: _saveSettings,
                    onRespondOffer: (offerId, accept, trust) async {
                      await api.respondOffer(
                        offerId: offerId,
                        accept: accept,
                        trust: trust,
                      );
                      await _refresh();
                      _scheduleNextPoll();
                    },
                    onUntrustPeer: (fpHex) async {
                      await api.untrustPeer(fpHex: fpHex);
                      await _refresh();
                    },
                    onCopyMessage: (text, toast) {
                      Clipboard.setData(ClipboardData(text: text));
                      _snack(toast);
                    },
                  ),
                _ => SettingsTab(
                    streams: _streams,
                    compress: _compress,
                    stripExif: _stripExif,
                    maxKbpsCtrl: _maxKbpsCtrl,
                    onStreamsChanged: (v) => setState(() => _streams = v),
                    onCompressChanged: (v) => setState(() => _compress = v),
                    onStripExifChanged: (v) {
                      setState(() => _stripExif = v);
                      setStripExifEnabled(v);
                    },
                    onSaveSettings: _saveSettings,
                  ),
              };

    final destinations = [
      NavigationDestination(
        icon: Badge(
          isLabelVisible: activeSend,
          backgroundColor: accent,
          child: const Icon(Icons.north_east_rounded),
        ),
        label: 'Send',
      ),
      NavigationDestination(
        icon: Badge(
          isLabelVisible: offerBadge > 0 || activeReceive,
          backgroundColor: offerBadge > 0 ? warning : accent,
          label: offerBadge > 0 ? Text('$offerBadge') : null,
          child: const Icon(Icons.south_west_rounded),
        ),
        label: 'Receive',
      ),
      const NavigationDestination(
        icon: Icon(Icons.tune_rounded),
        label: 'Settings',
      ),
    ];

    return Scaffold(
      appBar: AppBar(
        title: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Container(
              width: 30,
              height: 30,
              decoration: BoxDecoration(
                color: accent,
                borderRadius: BorderRadius.circular(8),
              ),
              child: Icon(
                Icons.swap_horiz_rounded,
                color: RlsendColors.onAccent(brightness),
                size: 18,
              ),
            ),
            const SizedBox(width: 10),
            const Text(
              'rlsend',
              style: TextStyle(fontWeight: FontWeight.w700, letterSpacing: -0.35),
            ),
          ],
        ),
        actions: [
          if (snap != null && snap.ready)
            Padding(
              padding: const EdgeInsets.only(right: 16),
              child: Center(
                child: Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 5,
                  ),
                  decoration: BoxDecoration(
                    color: RlsendColors.muted(brightness),
                    borderRadius: BorderRadius.circular(999),
                    border: Border.all(color: RlsendColors.border(brightness)),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Container(
                        width: 7,
                        height: 7,
                        decoration: BoxDecoration(
                          color: success,
                          shape: BoxShape.circle,
                        ),
                      ),
                      const SizedBox(width: 6),
                      Text(
                        '${snap.settings.deviceName} · :${snap.port}',
                        style: Theme.of(context).textTheme.bodySmall?.copyWith(
                              fontWeight: FontWeight.w600,
                              color: RlsendColors.fg(brightness),
                            ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
        ],
      ),
      body: Row(
        children: [
          if (wide) ...[
            NavigationRail(
              selectedIndex: _tab,
              onDestinationSelected: (i) => setState(() => _tab = i),
              labelType: NavigationRailLabelType.all,
              destinations: [
                NavigationRailDestination(
                  icon: Badge(
                    isLabelVisible: activeSend,
                    backgroundColor: accent,
                    child: const Icon(Icons.north_east_rounded),
                  ),
                  label: const Text('Send'),
                ),
                NavigationRailDestination(
                  icon: Badge(
                    isLabelVisible: offerBadge > 0 || activeReceive,
                    backgroundColor: offerBadge > 0 ? warning : accent,
                    label: offerBadge > 0 ? Text('$offerBadge') : null,
                    child: const Icon(Icons.south_west_rounded),
                  ),
                  label: const Text('Receive'),
                ),
                const NavigationRailDestination(
                  icon: Icon(Icons.tune_rounded),
                  label: Text('Settings'),
                ),
              ],
            ),
            VerticalDivider(
              width: 1,
              thickness: 1,
              color: RlsendColors.border(brightness),
            ),
          ],
          Expanded(
            child: Column(
              children: [
                if (sendProgress != null)
                  StickyProgressBar(
                    progress: sendProgress,
                    onTap: () => setState(() => _tab = 0),
                    onTogglePause: () async {
                      if (!setTransferPaused(
                        isSend: true,
                        paused: !sendProgress.paused,
                      )) {
                        await api.setPaused(paused: !sendProgress.paused);
                      }
                      await _refresh();
                    },
                    onCancel: () async {
                      if (!cancelTransferDirection(isSend: true)) {
                        await api.cancelTransfer();
                      }
                      await _refresh();
                    },
                  ),
                if (recvProgress != null)
                  StickyProgressBar(
                    progress: recvProgress,
                    onTap: () => setState(() => _tab = 1),
                    onTogglePause: () async {
                      if (!setTransferPaused(
                        isSend: false,
                        paused: !recvProgress.paused,
                      )) {
                        await api.setPaused(paused: !recvProgress.paused);
                      }
                      await _refresh();
                    },
                    onCancel: () async {
                      if (!cancelTransferDirection(isSend: false)) {
                        await api.cancelTransfer();
                      }
                      await _refresh();
                    },
                  ),
                if (_notifText != null)
                  StatusToastBanner(
                    message: _notifText!,
                    tone: _notifTone,
                    visible: _notifVisible,
                    persistent: _notifPersistent,
                    onClose: _dismissNotification,
                  ),
                Expanded(child: body),
              ],
            ),
          ),
        ],
      ),
      bottomNavigationBar: wide
          ? null
          : DecoratedBox(
              decoration: BoxDecoration(
                border: Border(
                  top: BorderSide(color: RlsendColors.border(brightness)),
                ),
              ),
              child: NavigationBar(
                selectedIndex: _tab,
                onDestinationSelected: (i) => setState(() => _tab = i),
                destinations: destinations,
              ),
            ),
    );
  }
}
