import 'dart:async';
import 'dart:io';

import 'package:android_file_picker/android_file_picker.dart';
import 'package:desktop_drop/desktop_drop.dart';
import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:path_provider/path_provider.dart';

import 'src/rust/api.dart' as api;
import 'src/rust/cancel_item.dart';
import 'src/rust/frb_generated.dart';
import 'src/ui/file_icons.dart';
import 'src/ui/pair_device_card.dart';
import 'src/ui/status_banner.dart';
import 'src/ui/theme.dart';
import 'src/ui/transfer_progress_panel.dart';

const int _defaultPort = 41234;
const String _androidPublicDownloads = '/storage/emulated/0/Download/rlsend';
const MethodChannel _storageChannel = MethodChannel('com.rlsend/storage');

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
  api.EngineSnapshot? _snap;
  String? _error;
  bool _dragging = false;
  bool _hasAllFilesAccess = true;

  final List<String> _selectedPaths = [];
  final Set<String> _selectedFolders = {};
  final Map<String, bool> _isDirCache = {};
  final Set<String> _cancelledItemKeys = {};
  bool _hadActiveProgress = false;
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
      _poll = Timer.periodic(
        const Duration(milliseconds: 250),
        (_) => _refresh(),
      );
    } catch (e) {
      setState(() => _error = 'Engine init failed: $e');
    }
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
    final resolvedTone =
        tone ?? toneForStatus(text, isActive: persistent);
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
    final p = snap.progress;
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
    final prevProgress = _snap?.progress;
    final hasProgress = snap.progress != null;
    final justFinished = _hadActiveProgress && !hasProgress;
    final isActiveSend = snap.progress?.direction == 'send';
    final statusChanged =
        snap.lastStatus != null && snap.lastStatus != _lastSeenStatus;
    final errorChanged =
        snap.lastError != null && snap.lastError != _lastSeenError;

    setState(() {
      if (justFinished) {
        _cancelledItemKeys.clear();
      }
      _hadActiveProgress = hasProgress;
      _snap = snap;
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
      } else if (prevProgress == null && isActiveSend) {
        _showNotification(
          'Sending ${snap.progress!.totalFiles} item(s) to ${snap.progress!.peerName}...',
          tone: NotificationTone.active,
          persistent: true,
        );
      }
    });

    _syncAndroidTransferNotification(snap, justFinished: justFinished);
  }

  @override
  void dispose() {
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

  Future<void> _pickFolder() async {
    final uri = await FilePicker.pickDirectory();
    if (uri == null) return;
    final dir = uri.isScheme('file') ? uri.toFilePath() : uri.toString();
    setState(() {
      if (!_selectedPaths.contains(dir)) {
        _selectedPaths.add(dir);
        _selectedFolders.add(dir);
        _isDirCache[dir] = true;
      }
    });
  }

  Future<void> _sendTo(String target, {String? pinFp}) async {
    if (_selectedPaths.isEmpty) {
      _snack('Select or drop files/folders first.');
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
      await api.sendPaths(
        target: target.trim(),
        paths: List.of(_selectedPaths),
        pinFp: pinFp,
      );
      _snack(
        'Sending ${_selectedPaths.length} item(s)...',
        tone: NotificationTone.active,
        persistent: true,
      );
    } catch (e) {
      _snack('Send error: $e');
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
    } catch (e) {
      _snack('Text send failed: $e');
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
    } catch (e) {
      _snack('Failed to save settings: $e');
    }
  }

  Widget _wrapContent(List<Widget> children) {
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 860),
        child: ListView(
          padding: const EdgeInsets.fromLTRB(20, 18, 20, 28),
          children: children,
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final accent = RlsendColors.accent(brightness);
    final warning = RlsendColors.warningColor(brightness);
    final success = RlsendColors.successColor(brightness);
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final snap = _snap;
    final progress = snap?.progress;
    final offerBadge = snap?.incomingOffers.length ?? 0;
    final activeReceive = progress?.direction == 'receive';
    final activeSend = progress?.direction == 'send';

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
                0 => _buildSendTab(snap),
                1 => _buildReceiveTab(snap),
                _ => _buildSettingsTab(snap),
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
                // Sticky overall transfer progress bar pinned across all tabs
                if (progress != null)
                  StickyProgressBar(
                    progress: progress,
                    onTap: () => setState(
                      () => _tab = progress.direction == 'receive' ? 1 : 0,
                    ),
                    onTogglePause: () => api.setPaused(paused: !progress.paused),
                    onCancel: () => api.cancelTransfer(),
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

  Widget _buildSectionHeader(String title, {Widget? trailing}) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: Row(
        children: [
          Expanded(
            child: Text(title, style: Theme.of(context).textTheme.titleMedium),
          ),
          ?trailing,
        ],
      ),
    );
  }

  Widget _buildSendTab(api.EngineSnapshot snap) {
    final brightness = Theme.of(context).brightness;
    final accent = RlsendColors.accent(brightness);
    final danger = RlsendColors.dangerColor(brightness);
    final progress = snap.progress;
    final activeSendProgress =
        (progress != null && progress.direction == 'send') ? progress : null;
    final groupsByKey = <String, TransferGroupItem>{
      if (activeSendProgress != null)
        for (final g in groupTransferFiles(activeSendProgress.files)) g.key: g,
    };

    // Include any active transfer groups that aren't currently in _selectedPaths
    // (e.g. if the user cleared/modified selection mid-transfer).
    final selectedKeys = _selectedPaths.map(_itemKeyForPath).toSet();
    final orphanGroups = activeSendProgress != null
        ? groupsByKey.values
            .where((g) => !selectedKeys.contains(g.key))
            .toList()
        : const <TransferGroupItem>[];
    final totalRows = _selectedPaths.length + orphanGroups.length;

    return _wrapContent([
      // Unified Drop Zone + Selected Items + Inline Transfer Progress
      DropTarget(
        onDragEntered: (_) => setState(() => _dragging = true),
        onDragExited: (_) => setState(() => _dragging = false),
        onDragDone: (details) {
          setState(() {
            _dragging = false;
            for (final f in details.files) {
              if (!_selectedPaths.contains(f.path)) {
                _selectedPaths.add(f.path);
              }
            }
          });
        },
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 160),
          padding: const EdgeInsets.all(20),
          decoration: BoxDecoration(
            color: _dragging
                ? RlsendColors.softTint(accent, brightness)
                : RlsendColors.surface(brightness),
            borderRadius: BorderRadius.circular(14),
            border: Border.all(
              color: _dragging ? accent : RlsendColors.border(brightness),
              width: _dragging ? 1.8 : 1.15,
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              // Compact drop header
              Column(
                children: [
                  Container(
                    width: 48,
                    height: 48,
                    decoration: BoxDecoration(
                      color: RlsendColors.softTint(accent, brightness),
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: Icon(
                      _dragging
                          ? Icons.download_done_rounded
                          : Icons.file_upload_outlined,
                      size: 25,
                      color: accent,
                    ),
                  ),
                  const SizedBox(height: 10),
                  Text(
                    _dragging
                        ? 'Release to add items'
                        : 'Drop files or folders to send',
                    style: Theme.of(context).textTheme.titleMedium,
                    textAlign: TextAlign.center,
                  ),
                  const SizedBox(height: 3),
                  Text(
                    activeSendProgress != null
                        ? 'Transfer progress and cancel controls appear inline below'
                        : 'Pick items below or drag them straight onto this box',
                    style: Theme.of(context).textTheme.bodySmall,
                    textAlign: TextAlign.center,
                  ),
                  const SizedBox(height: 14),
                  Wrap(
                    spacing: 10,
                    runSpacing: 8,
                    alignment: WrapAlignment.center,
                    children: [
                      FilledButton.icon(
                        onPressed: _pickFiles,
                        icon: const Icon(Icons.note_add_outlined, size: 18),
                        label: const Text('Pick files'),
                      ),
                      OutlinedButton.icon(
                        onPressed: _pickFolder,
                        style: OutlinedButton.styleFrom(
                          foregroundColor: accent,
                          side: BorderSide(
                            color: accent.withValues(alpha: 0.45),
                          ),
                        ),
                        icon: const Icon(
                          Icons.create_new_folder_outlined,
                          size: 18,
                        ),
                        label: const Text('Pick folder'),
                      ),
                      if (_selectedPaths.isNotEmpty)
                        TextButton.icon(
                          onPressed: () => setState(() {
                            _selectedPaths.clear();
                            _selectedFolders.clear();
                            _isDirCache.clear();
                          }),
                          style: TextButton.styleFrom(
                            foregroundColor: danger,
                          ),
                          icon: const Icon(Icons.delete_outline_rounded, size: 18),
                          label: const Text('Clear all'),
                        ),
                    ],
                  ),
                ],
              ),

              if (totalRows > 0) ...[
                const SizedBox(height: 16),
                const Divider(),
                const SizedBox(height: 10),
                Row(
                  children: [
                    Text(
                      activeSendProgress != null
                          ? 'Transferring ($totalRows)'
                          : 'Selected ($totalRows)',
                      style: Theme.of(context).textTheme.bodySmall?.copyWith(
                            fontWeight: FontWeight.w600,
                            color: RlsendColors.fg(brightness),
                          ),
                    ),
                    const Spacer(),
                    if (totalRows > 4)
                      Text(
                        'Scroll for more',
                        style: Theme.of(context).textTheme.bodySmall?.copyWith(
                              fontSize: 11,
                            ),
                      ),
                  ],
                ),
                const SizedBox(height: 8),
                // Scrollable selected files / folders list with inline progress
                ConstrainedBox(
                  constraints: const BoxConstraints(maxHeight: 340),
                  child: Scrollbar(
                    controller: _selectedScrollCtrl,
                    child: ListView.separated(
                      controller: _selectedScrollCtrl,
                      shrinkWrap: true,
                      padding: const EdgeInsets.only(right: 6),
                      itemCount: totalRows,
                      separatorBuilder: (_, _) => const SizedBox(height: 7),
                      itemBuilder: (ctx, index) {
                        if (index < _selectedPaths.length) {
                          final path = _selectedPaths[index];
                          final key = _itemKeyForPath(path);
                          final group = groupsByKey[key];
                          if (activeSendProgress != null && group != null) {
                            return TransferGroupRow(
                              item: group,
                              bytesPerSec:
                                  activeSendProgress.bytesPerSec.toDouble(),
                              paused: activeSendProgress.paused,
                              cancelled: _cancelledItemKeys.contains(group.key),
                              onCancel: () => _cancelSingleItem(group),
                            );
                          }
                          return _buildSelectedPathRow(
                            path,
                            brightness,
                            queuedHint: activeSendProgress != null,
                          );
                        }
                        final orphan =
                            orphanGroups[index - _selectedPaths.length];
                        return TransferGroupRow(
                          item: orphan,
                          bytesPerSec:
                              activeSendProgress!.bytesPerSec.toDouble(),
                          paused: activeSendProgress.paused,
                          cancelled: _cancelledItemKeys.contains(orphan.key),
                          onCancel: () => _cancelSingleItem(orphan),
                        );
                      },
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
      const SizedBox(height: 22),

      // Nearby devices
      _buildSectionHeader(
        snap.peers.isEmpty
            ? 'Nearby devices'
            : 'Nearby devices (${snap.peers.length})',
        trailing: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            IconButton(
              tooltip: 'Refresh nearby devices',
              style: IconButton.styleFrom(
                minimumSize: const Size(30, 30),
                tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                padding: EdgeInsets.zero,
              ),
              onPressed: _refreshingPeers ? null : _refreshNearbyDevices,
              icon: _refreshingPeers
                  ? SizedBox(
                      width: 14,
                      height: 14,
                      child: CircularProgressIndicator(
                        strokeWidth: 2,
                        color: accent,
                      ),
                    )
                  : Icon(
                      Icons.refresh_rounded,
                      size: 18,
                      color: RlsendColors.fg(brightness),
                    ),
            ),
            const SizedBox(width: 6),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
              decoration: BoxDecoration(
                color: RlsendColors.muted(brightness),
                borderRadius: BorderRadius.circular(999),
                border: Border.all(color: RlsendColors.border(brightness)),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    snap.peers.isEmpty
                        ? Icons.radar_rounded
                        : Icons.wifi_tethering_rounded,
                    size: 13,
                    color: snap.peers.isEmpty
                        ? RlsendColors.mutedFg(brightness)
                        : accent,
                  ),
                  const SizedBox(width: 5),
                  Text(
                    snap.peers.isEmpty ? 'Scanning' : 'LAN ready',
                    style: Theme.of(context).textTheme.bodySmall?.copyWith(
                          fontSize: 11.5,
                          fontWeight: FontWeight.w600,
                        ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
      if (snap.peers.isEmpty)
        Card(
          child: Padding(
            padding: const EdgeInsets.all(18),
            child: Row(
              children: [
                SizedBox(
                  width: 18,
                  height: 18,
                  child: CircularProgressIndicator(
                    strokeWidth: 2,
                    color: accent,
                  ),
                ),
                const SizedBox(width: 14),
                Expanded(
                  child: Text(
                    'Searching LAN via mDNS and UDP broadcast. Enter a peer address or pairing URI below to connect manually.',
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
              ],
            ),
          ),
        )
      else
        for (int i = 0; i < snap.peers.length; i++) ...[
          if (i > 0) const SizedBox(height: 8),
          _buildPeerCard(snap.peers[i], brightness),
        ],
      const SizedBox(height: 22),

      // Manual target
      _buildSectionHeader('Manual address or pairing URI'),
      Card(
        child: Padding(
          padding: const EdgeInsets.all(14),
          child: Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _targetCtrl,
                  decoration: const InputDecoration(
                    hintText: '192.168.1.10:41234 or rlsend://pair?...',
                    prefixIcon: Icon(Icons.link_rounded, size: 19),
                  ),
                ),
              ),
              const SizedBox(width: 10),
              IconButton.outlined(
                tooltip: 'Send text',
                style: IconButton.styleFrom(
                  minimumSize: const Size(42, 42),
                  side: BorderSide(color: RlsendColors.border(brightness)),
                ),
                icon: const Icon(Icons.chat_bubble_outline_rounded, size: 18),
                onPressed: () => _sendTextDialog(_targetCtrl.text.trim()),
              ),
              const SizedBox(width: 8),
              FilledButton.icon(
                onPressed: () => _sendTo(_targetCtrl.text.trim()),
                icon: const Icon(Icons.north_east_rounded, size: 17),
                label: const Text('Send'),
              ),
            ],
          ),
        ),
      ),
    ]);
  }

  Widget _buildSelectedPathRow(
    String path,
    Brightness brightness, {
    bool queuedHint = false,
  }) {
    final isFolder = _isFolderPath(path);
    final name = _basename(path);
    final visual = visualForItem(
      name,
      isFolder: isFolder,
      brightness: brightness,
    );
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      decoration: BoxDecoration(
        color: RlsendColors.muted(brightness),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: RlsendColors.border(brightness)),
      ),
      child: Row(
        children: [
          Container(
            width: 32,
            height: 32,
            decoration: BoxDecoration(
              color: RlsendColors.softTint(visual.color, brightness),
              borderRadius: BorderRadius.circular(8),
            ),
            child: Icon(
              visual.icon,
              color: visual.color,
              size: 17,
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  name,
                  style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                        fontWeight: FontWeight.w600,
                      ),
                  overflow: TextOverflow.ellipsis,
                ),
                Text(
                  queuedHint ? 'Added · send again to transfer · $path' : path,
                  style: Theme.of(context).textTheme.bodySmall?.copyWith(
                        fontSize: 11.5,
                      ),
                  overflow: TextOverflow.ellipsis,
                ),
              ],
            ),
          ),
          const SizedBox(width: 6),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
            decoration: BoxDecoration(
              color: RlsendColors.softTint(visual.color, brightness),
              borderRadius: BorderRadius.circular(6),
            ),
            child: Text(
              visual.kindLabel,
              style: TextStyle(
                fontSize: 10.5,
                fontWeight: FontWeight.w600,
                color: visual.color,
              ),
            ),
          ),
          const SizedBox(width: 2),
          IconButton(
            tooltip: isFolder ? 'Remove folder' : 'Remove file',
            style: IconButton.styleFrom(
              minimumSize: const Size(32, 32),
              tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            ),
            icon: const Icon(Icons.close_rounded, size: 17),
            color: RlsendColors.mutedFg(brightness),
            onPressed: () => setState(() {
              _selectedPaths.remove(path);
              _selectedFolders.remove(path);
              _isDirCache.remove(path);
            }),
          ),
        ],
      ),
    );
  }

  Widget _buildPeerCard(api.PeerView p, Brightness brightness) {
    final accent = RlsendColors.accent(brightness);
    final trustedColor = RlsendColors.successColor(brightness);
    return Card(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
        child: Row(
          children: [
            Container(
              width: 38,
              height: 38,
              decoration: BoxDecoration(
                color: RlsendColors.softTint(accent, brightness),
                borderRadius: BorderRadius.circular(10),
              ),
              child: Icon(
                Icons.devices_rounded,
                color: accent,
                size: 19,
              ),
            ),
            const SizedBox(width: 12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Flexible(
                        child: Text(
                          p.name,
                          style: Theme.of(context).textTheme.titleSmall,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      if (p.trusted) ...[
                        const SizedBox(width: 8),
                        Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 7,
                            vertical: 2,
                          ),
                          decoration: BoxDecoration(
                            color: RlsendColors.softTint(
                              trustedColor,
                              brightness,
                            ),
                            borderRadius: BorderRadius.circular(999),
                            border: Border.all(
                              color: trustedColor.withValues(alpha: 0.35),
                            ),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(
                                Icons.verified_user_outlined,
                                size: 12,
                                color: trustedColor,
                              ),
                              const SizedBox(width: 4),
                              Text(
                                'Trusted',
                                style: TextStyle(
                                  fontSize: 10.5,
                                  fontWeight: FontWeight.w700,
                                  color: trustedColor,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ],
                    ],
                  ),
                  const SizedBox(height: 2),
                  Text(
                    '${p.ip}:${p.port} · ${p.source} · ${p.fingerprint.substring(0, 12)}',
                    style: Theme.of(context).textTheme.bodySmall,
                    overflow: TextOverflow.ellipsis,
                  ),
                ],
              ),
            ),
            const SizedBox(width: 10),
            IconButton.outlined(
              tooltip: 'Send text',
              style: IconButton.styleFrom(
                minimumSize: const Size(40, 40),
                side: BorderSide(color: RlsendColors.border(brightness)),
              ),
              icon: const Icon(Icons.chat_bubble_outline_rounded, size: 17),
              onPressed: () => _sendTextDialog(
                '${p.ip}:${p.port}',
                pinFp: p.fingerprint,
              ),
            ),
            const SizedBox(width: 8),
            FilledButton.icon(
              onPressed: () => _sendTo(
                '${p.ip}:${p.port}',
                pinFp: p.fingerprint,
              ),
              icon: const Icon(Icons.north_east_rounded, size: 16),
              label: const Text('Send'),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildReceiveTab(api.EngineSnapshot snap) {
    final brightness = Theme.of(context).brightness;
    final warning = RlsendColors.warningColor(brightness);
    final success = RlsendColors.successColor(brightness);
    final danger = RlsendColors.dangerColor(brightness);
    final progress = snap.progress;
    final showReceiveProgress =
        progress != null && progress.direction == 'receive';

    return _wrapContent([
      if (Platform.isAndroid && !_hasAllFilesAccess) ...[
        Card(
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(14),
            side: BorderSide(
              color: warning.withValues(alpha: 0.45),
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'Saving to app-private folder',
                  style: Theme.of(context).textTheme.titleSmall,
                ),
                const SizedBox(height: 4),
                Text(
                  'Grant "All files access" so received files appear directly in your public Download/rlsend folder.',
                  style: Theme.of(context).textTheme.bodySmall,
                ),
                const SizedBox(height: 12),
                FilledButton.icon(
                  onPressed: () =>
                      _storageChannel.invokeMethod('requestAllFilesAccess'),
                  icon: const Icon(Icons.folder_shared_outlined, size: 18),
                  label: const Text('Save to public Downloads'),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 14),
      ],

      // Receive items list (overall bar is already sticky at the top)
      if (showReceiveProgress) ...[
        TransferProgressPanel(
          progress: progress,
          showHeader: false,
          onTogglePause: () => api.setPaused(paused: !progress.paused),
          onCancel: () => api.cancelTransfer(),
        ),
        const SizedBox(height: 16),
      ],

      // Incoming requests
      if (snap.incomingOffers.isNotEmpty) ...[
        _buildSectionHeader('Incoming requests (${snap.incomingOffers.length})'),
        for (int i = 0; i < snap.incomingOffers.length; i++) ...[
          if (i > 0) const SizedBox(height: 10),
          _buildOfferCard(snap.incomingOffers[i], brightness),
        ],
        const SizedBox(height: 20),
      ],

      // Redesigned Pair this device card
      PairDeviceCard(
        pairingUri: snap.pairingUri,
        lanIps: snap.lanIps,
        port: snap.port,
        fingerprint: snap.fingerprint,
        onCopyUri: () {
          Clipboard.setData(ClipboardData(text: snap.pairingUri));
          _snack('Pairing URI copied');
        },
        onCopyAddress: (addr) {
          Clipboard.setData(ClipboardData(text: addr));
          _snack('Copied $addr');
        },
        onCopyFingerprint: () {
          Clipboard.setData(ClipboardData(text: snap.fingerprint));
          _snack('Fingerprint copied');
        },
      ),
      const SizedBox(height: 22),

      // Identity & Storage (moved here from Settings; replaces duplicate Save location card)
      _buildIdentityStorageSection(brightness),
      const SizedBox(height: 22),

      // Received texts
      _buildSectionHeader('Received text snippets'),
      if (snap.texts.isEmpty)
        Card(
          child: Padding(
            padding: const EdgeInsets.all(18),
            child: Text(
              'No text snippets received yet.',
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
        )
      else
        for (int i = 0; i < snap.texts.length; i++) ...[
          if (i > 0) const SizedBox(height: 8),
          Card(
            child: ListTile(
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 16,
                vertical: 6,
              ),
              title: SelectableText(snap.texts[i].text),
              subtitle: Text('From ${snap.texts[i].peerName}'),
              trailing: IconButton.outlined(
                tooltip: 'Copy text',
                icon: const Icon(Icons.copy_rounded, size: 17),
                onPressed: () {
                  Clipboard.setData(ClipboardData(text: snap.texts[i].text));
                  _snack('Copied to clipboard');
                },
              ),
            ),
          ),
        ],
      const SizedBox(height: 22),

      // Trusted devices
      _buildSectionHeader('Trusted devices'),
      if (snap.trustedPeers.isEmpty)
        Card(
          child: Padding(
            padding: const EdgeInsets.all(18),
            child: Text(
              'No trusted devices yet.',
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
        )
      else
        for (int i = 0; i < snap.trustedPeers.length; i++) ...[
          if (i > 0) const SizedBox(height: 8),
          Card(
            child: ListTile(
              contentPadding: const EdgeInsets.symmetric(
                horizontal: 16,
                vertical: 4,
              ),
              leading: Container(
                width: 36,
                height: 36,
                decoration: BoxDecoration(
                  color: RlsendColors.softTint(success, brightness),
                  borderRadius: BorderRadius.circular(10),
                ),
                child: Icon(
                  Icons.verified_user_outlined,
                  color: success,
                  size: 18,
                ),
              ),
              title: Text(snap.trustedPeers[i].name),
              subtitle: Text(
                'sha256:${snap.trustedPeers[i].fingerprint.substring(0, 16)}',
              ),
              trailing: IconButton(
                tooltip: 'Remove trust',
                color: danger,
                icon: const Icon(Icons.delete_outline_rounded),
                onPressed: () =>
                    api.untrustPeer(fpHex: snap.trustedPeers[i].fingerprint),
              ),
            ),
          ),
        ],
    ]);
  }

  Widget _buildOfferCard(api.IncomingOfferView o, Brightness brightness) {
    final accent = RlsendColors.accent(brightness);
    final warning = RlsendColors.warningColor(brightness);
    final danger = RlsendColors.dangerColor(brightness);
    return Card(
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(
          color: accent.withValues(alpha: 0.45),
          width: 1.25,
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Container(
                  width: 36,
                  height: 36,
                  decoration: BoxDecoration(
                    color: RlsendColors.softTint(warning, brightness),
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: Icon(
                    o.text != null
                        ? Icons.chat_bubble_outline_rounded
                        : Icons.move_to_inbox_outlined,
                    color: warning,
                    size: 19,
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '${o.peerName} (${o.peerFp.substring(0, 12)})',
                        style: Theme.of(context).textTheme.titleSmall,
                      ),
                      const SizedBox(height: 2),
                      Text(
                        o.text != null
                            ? 'Text: ${o.text}'
                            : '${o.files.length} file(s) · ${formatBytes(o.totalBytes.toDouble())}',
                        style: Theme.of(context).textTheme.bodySmall,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ],
                  ),
                ),
              ],
            ),
            const SizedBox(height: 14),
            Wrap(
              spacing: 10,
              runSpacing: 8,
              children: [
                FilledButton.icon(
                  onPressed: () => api.respondOffer(
                    offerId: o.id,
                    accept: true,
                    trust: false,
                  ),
                  icon: const Icon(Icons.check_rounded, size: 17),
                  label: const Text('Accept'),
                ),
                FilledButton.tonalIcon(
                  onPressed: () => api.respondOffer(
                    offerId: o.id,
                    accept: true,
                    trust: true,
                  ),
                  icon: const Icon(Icons.verified_user_outlined, size: 17),
                  label: const Text('Accept & Trust'),
                ),
                OutlinedButton.icon(
                  onPressed: () => api.respondOffer(
                    offerId: o.id,
                    accept: false,
                    trust: false,
                  ),
                  style: OutlinedButton.styleFrom(
                    foregroundColor: danger,
                    side: BorderSide(
                      color: danger.withValues(alpha: 0.45),
                    ),
                  ),
                  icon: const Icon(Icons.close_rounded, size: 17),
                  label: const Text('Reject'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildIdentityStorageSection(Brightness brightness) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _buildSectionHeader('Identity & Storage'),
        Card(
          child: Padding(
            padding: const EdgeInsets.all(18),
            child: Column(
              children: [
                TextField(
                  controller: _nameCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Device name',
                    prefixIcon: Icon(Icons.badge_outlined, size: 19),
                  ),
                ),
                const SizedBox(height: 14),
                Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _outDirCtrl,
                        decoration: const InputDecoration(
                          labelText: 'Receive folder',
                          prefixIcon: Icon(Icons.folder_outlined, size: 19),
                        ),
                      ),
                    ),
                    const SizedBox(width: 10),
                    IconButton.outlined(
                      tooltip: 'Choose folder',
                      style: IconButton.styleFrom(
                        minimumSize: const Size(46, 46),
                        side: BorderSide(color: RlsendColors.border(brightness)),
                      ),
                      icon: const Icon(Icons.folder_open_rounded),
                      onPressed: () async {
                        final uri = await FilePicker.pickDirectory();
                        if (uri != null) {
                          _outDirCtrl.text = uri.isScheme('file')
                              ? uri.toFilePath()
                              : uri.toString();
                        }
                      },
                    ),
                  ],
                ),
                const SizedBox(height: 14),
                DropdownButtonFormField<String>(
                  initialValue: _conflict,
                  decoration: const InputDecoration(
                    labelText: 'Conflict policy',
                    prefixIcon: Icon(Icons.rule_folder_outlined, size: 19),
                  ),
                  items: const [
                    DropdownMenuItem(value: 'rename', child: Text('Rename')),
                    DropdownMenuItem(
                      value: 'overwrite',
                      child: Text('Overwrite'),
                    ),
                    DropdownMenuItem(value: 'skip', child: Text('Skip')),
                    DropdownMenuItem(value: 'ask', child: Text('Ask')),
                  ],
                  onChanged: (v) => setState(() => _conflict = v ?? 'rename'),
                ),
                const SizedBox(height: 16),
                Align(
                  alignment: Alignment.centerRight,
                  child: FilledButton.icon(
                    onPressed: _saveSettings,
                    icon: const Icon(Icons.check_rounded, size: 18),
                    label: const Text('Save'),
                  ),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildSettingsTab(api.EngineSnapshot snap) {
    final brightness = Theme.of(context).brightness;
    final accent = RlsendColors.accent(brightness);
    return _wrapContent([
      _buildSectionHeader('Transfer Engine'),
      Card(
        child: Padding(
          padding: const EdgeInsets.all(18),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      'Max parallel TCP streams',
                      style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                            fontWeight: FontWeight.w600,
                          ),
                    ),
                  ),
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 10,
                      vertical: 3.5,
                    ),
                    decoration: BoxDecoration(
                      color: RlsendColors.softTint(accent, brightness),
                      borderRadius: BorderRadius.circular(999),
                    ),
                    child: Text(
                      '$_streams',
                      style: TextStyle(
                        fontWeight: FontWeight.w700,
                        color: accent,
                      ),
                    ),
                  ),
                ],
              ),
              Slider(
                value: _streams.toDouble(),
                min: 1,
                max: 16,
                divisions: 15,
                label: '$_streams',
                onChanged: (v) => setState(() => _streams = v.round()),
              ),
              const Divider(),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('Fast zstd compression'),
                subtitle:
                    const Text('Auto-skips already-compressed files & media'),
                value: _compress,
                onChanged: (v) => setState(() => _compress = v),
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _maxKbpsCtrl,
                keyboardType: TextInputType.number,
                decoration: const InputDecoration(
                  labelText: 'Bandwidth limit (KB/s, 0 = unlimited)',
                  prefixIcon: Icon(Icons.speed_rounded, size: 19),
                ),
              ),
            ],
          ),
        ),
      ),
      const SizedBox(height: 20),
      Align(
        alignment: Alignment.centerRight,
        child: FilledButton.icon(
          onPressed: _saveSettings,
          icon: const Icon(Icons.check_rounded, size: 18),
          label: const Text('Save settings'),
        ),
      ),
    ]);
  }
}
