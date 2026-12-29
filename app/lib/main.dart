import 'dart:async';
import 'dart:io';

import 'package:desktop_drop/desktop_drop.dart';
import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:path_provider/path_provider.dart';
import 'package:qr_flutter/qr_flutter.dart';

import 'src/rust/api.dart' as api;
import 'src/rust/frb_generated.dart';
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
      final rawHost = Platform.localHostname;
      final name = rawHost.isNotEmpty && rawHost.toLowerCase() != 'localhost'
          ? rawHost
          : 'rlsend-${Platform.operatingSystem}';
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
    try {
      final snap = await api.getSnapshot();
      if (!mounted) return;
      _applySnapshot(snap);
    } catch (_) {}
  }

  void _applySnapshot(api.EngineSnapshot snap) {
    setState(() {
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
    });
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _poll?.cancel();
    _targetCtrl.dispose();
    _textCtrl.dispose();
    _nameCtrl.dispose();
    _outDirCtrl.dispose();
    _maxKbpsCtrl.dispose();
    super.dispose();
  }

  void _snack(String msg) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
  }

  bool _isFolderPath(String path) {
    if (_selectedFolders.contains(path)) return true;
    try {
      return FileSystemEntity.isDirectorySync(path);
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

  Future<void> _pickFiles() async {
    final files = await FilePicker.pickFiles();
    if (files.isEmpty) return;
    setState(() {
      for (final f in files) {
        if (f.path != null && !_selectedPaths.contains(f.path)) {
          _selectedPaths.add(f.path!);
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
    try {
      await api.sendPaths(
        target: target.trim(),
        paths: List.of(_selectedPaths),
        pinFp: pinFp,
      );
      _snack('Sending ${_selectedPaths.length} item(s)...');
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
        constraints: const BoxConstraints(maxWidth: 840),
        child: ListView(
          padding: const EdgeInsets.fromLTRB(20, 20, 20, 28),
          children: children,
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final snap = _snap;
    final offerBadge = snap?.incomingOffers.length ?? 0;
    final activeReceive = snap?.progress?.direction == 'receive';
    final activeSend = snap?.progress?.direction == 'send';

    final body = _error != null
        ? Center(
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Card(
                color: RlsendColors.softTint(
                  RlsendColors.destructive,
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
          backgroundColor: RlsendColors.primary,
          child: const Icon(Icons.upload_file_rounded),
        ),
        label: 'Send',
      ),
      NavigationDestination(
        icon: Badge(
          isLabelVisible: offerBadge > 0 || activeReceive,
          backgroundColor:
              offerBadge > 0 ? RlsendColors.amber : RlsendColors.primary,
          label: offerBadge > 0 ? Text('$offerBadge') : null,
          child: const Icon(Icons.download_rounded),
        ),
        label: 'Receive',
      ),
      const NavigationDestination(
        icon: Icon(Icons.settings_rounded),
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
                color: RlsendColors.primary,
                borderRadius: BorderRadius.circular(8),
              ),
              child: const Icon(
                Icons.swap_horiz_rounded,
                color: Colors.white,
                size: 18,
              ),
            ),
            const SizedBox(width: 10),
            const Text(
              'rlsend',
              style: TextStyle(fontWeight: FontWeight.w700, letterSpacing: -0.3),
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
                        decoration: const BoxDecoration(
                          color: RlsendColors.success,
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
                    backgroundColor: RlsendColors.primary,
                    child: const Icon(Icons.upload_file_rounded),
                  ),
                  label: const Text('Send'),
                ),
                NavigationRailDestination(
                  icon: Badge(
                    isLabelVisible: offerBadge > 0 || activeReceive,
                    backgroundColor: offerBadge > 0
                        ? RlsendColors.amber
                        : RlsendColors.primary,
                    label: offerBadge > 0 ? Text('$offerBadge') : null,
                    child: const Icon(Icons.download_rounded),
                  ),
                  label: const Text('Receive'),
                ),
                const NavigationRailDestination(
                  icon: Icon(Icons.settings_rounded),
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
          Expanded(child: body),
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

  Widget _buildActiveBanner({
    required api.ProgressView progress,
    required VoidCallback onOpen,
  }) {
    final brightness = Theme.of(context).brightness;
    final isSend = progress.direction == 'send';
    final total = progress.totalBytes.toDouble();
    final done = progress.doneBytes.toDouble();
    final pct = total > 0 ? ((done / total).clamp(0.0, 1.0) * 100).round() : 0;
    final eta = formatEta(
      progress.etaSecs?.toInt(),
      paused: progress.paused,
      completed: progress.totalFiles > 0 &&
          progress.doneFiles >= progress.totalFiles,
    );

    return Padding(
      padding: const EdgeInsets.only(bottom: 14),
      child: InkWell(
        onTap: onOpen,
        borderRadius: BorderRadius.circular(12),
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
          decoration: BoxDecoration(
            color: RlsendColors.softTint(RlsendColors.primary, brightness),
            borderRadius: BorderRadius.circular(12),
            border: Border.all(
              color: RlsendColors.primary.withValues(alpha: 0.3),
            ),
          ),
          child: Row(
            children: [
              Icon(
                isSend ? Icons.north_east_rounded : Icons.south_west_rounded,
                size: 18,
                color: RlsendColors.primary,
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  '${isSend ? 'Sending' : 'Receiving'} · $pct% · $eta',
                  style: const TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                    color: RlsendColors.primary,
                  ),
                ),
              ),
              Text(
                'View',
                style: TextStyle(
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                  color: RlsendColors.fg(brightness),
                ),
              ),
              const SizedBox(width: 4),
              Icon(
                Icons.chevron_right_rounded,
                size: 18,
                color: RlsendColors.fg(brightness),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildStatusBanner(String text, {bool isError = false}) {
    final brightness = Theme.of(context).brightness;
    final color = isError ? RlsendColors.destructive : RlsendColors.primary;
    return Padding(
      padding: const EdgeInsets.only(bottom: 14),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
        decoration: BoxDecoration(
          color: isError
              ? RlsendColors.softTint(color, brightness)
              : RlsendColors.muted(brightness),
          borderRadius: BorderRadius.circular(12),
          border: Border.all(
            color: isError
                ? color.withValues(alpha: 0.35)
                : RlsendColors.border(brightness),
          ),
        ),
        child: Row(
          children: [
            Icon(
              isError ? Icons.error_outline_rounded : Icons.info_outline_rounded,
              size: 18,
              color: isError ? color : RlsendColors.mutedFg(brightness),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                text,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: isError
                          ? RlsendColors.destructive
                          : RlsendColors.mutedFg(brightness),
                    ),
              ),
            ),
          ],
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
    final progress = snap.progress;
    final showSendProgress = progress != null && progress.direction == 'send';
    final showReceiveBanner =
        progress != null && progress.direction == 'receive';

    return _wrapContent([
      if (showSendProgress) ...[
        TransferProgressPanel(
          progress: progress,
          onTogglePause: () => api.setPaused(paused: !progress.paused),
          onCancel: () => api.cancelTransfer(),
        ),
        const SizedBox(height: 16),
      ],
      if (showReceiveBanner)
        _buildActiveBanner(
          progress: progress,
          onOpen: () => setState(() => _tab = 1),
        ),
      if (snap.lastError != null)
        _buildStatusBanner(snap.lastError!, isError: true),
      if (snap.lastStatus != null) _buildStatusBanner(snap.lastStatus!),

      // Drop Zone Card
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
          padding: const EdgeInsets.all(24),
          decoration: BoxDecoration(
            color: _dragging
                ? RlsendColors.softTint(RlsendColors.primary, brightness)
                : RlsendColors.surface(brightness),
            borderRadius: BorderRadius.circular(16),
            border: Border.all(
              color: _dragging
                  ? RlsendColors.primary
                  : RlsendColors.border(brightness),
              width: _dragging ? 2 : 1.25,
            ),
          ),
          child: Column(
            children: [
              Container(
                width: 52,
                height: 52,
                decoration: BoxDecoration(
                  color: RlsendColors.softTint(
                    RlsendColors.primary,
                    brightness,
                  ),
                  borderRadius: BorderRadius.circular(14),
                ),
                child: const Icon(
                  Icons.drive_folder_upload_rounded,
                  size: 28,
                  color: RlsendColors.primary,
                ),
              ),
              const SizedBox(height: 12),
              Text(
                _dragging
                    ? 'Release to add items'
                    : 'Drop files, folders, or archives here',
                style: Theme.of(context).textTheme.titleMedium,
                textAlign: TextAlign.center,
              ),
              const SizedBox(height: 4),
              Text(
                'Each file and folder tracks its own progress with ETA',
                style: Theme.of(context).textTheme.bodySmall,
                textAlign: TextAlign.center,
              ),
              const SizedBox(height: 16),
              Wrap(
                spacing: 10,
                runSpacing: 10,
                alignment: WrapAlignment.center,
                children: [
                  FilledButton.icon(
                    onPressed: _pickFiles,
                    icon: const Icon(Icons.insert_drive_file_rounded, size: 18),
                    label: const Text('Pick files'),
                  ),
                  OutlinedButton.icon(
                    onPressed: _pickFolder,
                    style: OutlinedButton.styleFrom(
                      foregroundColor: RlsendColors.primary,
                      side: BorderSide(
                        color: RlsendColors.primary.withValues(alpha: 0.45),
                      ),
                    ),
                    icon: const Icon(Icons.folder_rounded, size: 18),
                    label: const Text('Pick folder'),
                  ),
                  if (_selectedPaths.isNotEmpty)
                    TextButton.icon(
                      onPressed: () => setState(() {
                        _selectedPaths.clear();
                        _selectedFolders.clear();
                      }),
                      style: TextButton.styleFrom(
                        foregroundColor: RlsendColors.destructive,
                      ),
                      icon: const Icon(Icons.delete_sweep_rounded, size: 18),
                      label: const Text('Clear all'),
                    ),
                ],
              ),
              if (_selectedPaths.isNotEmpty) ...[
                const SizedBox(height: 18),
                const Divider(),
                const SizedBox(height: 12),
                for (int i = 0; i < _selectedPaths.length; i++) ...[
                  if (i > 0) const SizedBox(height: 6),
                  _buildSelectedPathRow(_selectedPaths[i], brightness),
                ],
              ],
            ],
          ),
        ),
      ),
      const SizedBox(height: 24),

      // Nearby devices
      _buildSectionHeader(
        snap.peers.isEmpty
            ? 'Nearby devices'
            : 'Nearby devices (${snap.peers.length})',
        trailing: Container(
          padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
          decoration: BoxDecoration(
            color: RlsendColors.muted(brightness),
            borderRadius: BorderRadius.circular(999),
          ),
          child: Text(
            snap.peers.isEmpty ? 'Scanning...' : 'LAN Ready',
            style: Theme.of(context).textTheme.bodySmall?.copyWith(
                  fontSize: 11.5,
                  fontWeight: FontWeight.w600,
                ),
          ),
        ),
      ),
      if (snap.peers.isEmpty)
        Card(
          child: Padding(
            padding: const EdgeInsets.all(20),
            child: Row(
              children: [
                const SizedBox(
                  width: 20,
                  height: 20,
                  child: CircularProgressIndicator(strokeWidth: 2.2),
                ),
                const SizedBox(width: 14),
                Expanded(
                  child: Text(
                    'Searching LAN via mDNS & UDP broadcast. Use manual address or pairing URI below if needed.',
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
      const SizedBox(height: 24),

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
                    prefixIcon: Icon(Icons.link_rounded, size: 20),
                  ),
                ),
              ),
              const SizedBox(width: 10),
              IconButton.outlined(
                tooltip: 'Send text',
                style: IconButton.styleFrom(
                  minimumSize: const Size(44, 44),
                  side: BorderSide(color: RlsendColors.border(brightness)),
                ),
                icon: const Icon(Icons.text_snippet_rounded, size: 20),
                onPressed: () => _sendTextDialog(_targetCtrl.text.trim()),
              ),
              const SizedBox(width: 8),
              FilledButton.icon(
                onPressed: () => _sendTo(_targetCtrl.text.trim()),
                icon: const Icon(Icons.send_rounded, size: 18),
                label: const Text('Send'),
              ),
            ],
          ),
        ),
      ),
    ]);
  }

  Widget _buildSelectedPathRow(String path, Brightness brightness) {
    final isFolder = _isFolderPath(path);
    final accent = isFolder ? RlsendColors.primary : RlsendColors.amber;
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
            width: 30,
            height: 30,
            decoration: BoxDecoration(
              color: RlsendColors.softTint(accent, brightness),
              borderRadius: BorderRadius.circular(8),
            ),
            child: Icon(
              isFolder ? Icons.folder_rounded : Icons.insert_drive_file_rounded,
              color: accent,
              size: 16,
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  _basename(path),
                  style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                        fontWeight: FontWeight.w600,
                      ),
                  overflow: TextOverflow.ellipsis,
                ),
                Text(
                  path,
                  style: Theme.of(context).textTheme.bodySmall?.copyWith(
                        fontSize: 11.5,
                      ),
                  overflow: TextOverflow.ellipsis,
                ),
              ],
            ),
          ),
          IconButton(
            tooltip: 'Remove item',
            icon: const Icon(Icons.close_rounded, size: 18),
            onPressed: () => setState(() {
              _selectedPaths.remove(path);
              _selectedFolders.remove(path);
            }),
          ),
        ],
      ),
    );
  }

  Widget _buildPeerCard(api.PeerView p, Brightness brightness) {
    final accent = p.trusted ? RlsendColors.success : RlsendColors.primary;
    return Card(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
        child: Row(
          children: [
            Container(
              width: 40,
              height: 40,
              decoration: BoxDecoration(
                color: RlsendColors.softTint(accent, brightness),
                borderRadius: BorderRadius.circular(10),
              ),
              child: Icon(
                p.trusted ? Icons.verified_user_rounded : Icons.devices_rounded,
                color: accent,
                size: 20,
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
                        const SizedBox(width: 6),
                        Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 7,
                            vertical: 2,
                          ),
                          decoration: BoxDecoration(
                            color: RlsendColors.softTint(
                              RlsendColors.success,
                              brightness,
                            ),
                            borderRadius: BorderRadius.circular(999),
                          ),
                          child: const Text(
                            'Trusted',
                            style: TextStyle(
                              fontSize: 10.5,
                              fontWeight: FontWeight.w700,
                              color: RlsendColors.success,
                            ),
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
                minimumSize: const Size(42, 42),
                side: BorderSide(color: RlsendColors.border(brightness)),
              ),
              icon: const Icon(Icons.text_snippet_rounded, size: 18),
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
              icon: const Icon(Icons.send_rounded, size: 16),
              label: const Text('Send'),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildReceiveTab(api.EngineSnapshot snap) {
    final brightness = Theme.of(context).brightness;
    final progress = snap.progress;
    final showReceiveProgress =
        progress != null && progress.direction == 'receive';
    final showSendBanner = progress != null && progress.direction == 'send';

    return _wrapContent([
      if (Platform.isAndroid && !_hasAllFilesAccess) ...[
        Card(
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(14),
            side: BorderSide(
              color: RlsendColors.amber.withValues(alpha: 0.45),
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
                  icon: const Icon(Icons.folder_shared_rounded, size: 18),
                  label: const Text('Save to public Downloads'),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 14),
      ],

      // Receiver progress panel (overall + per-file/folder + ETA)
      if (showReceiveProgress) ...[
        TransferProgressPanel(
          progress: progress,
          onTogglePause: () => api.setPaused(paused: !progress.paused),
          onCancel: () => api.cancelTransfer(),
        ),
        const SizedBox(height: 16),
      ],
      if (showSendBanner)
        _buildActiveBanner(
          progress: progress,
          onOpen: () => setState(() => _tab = 0),
        ),

      if (snap.lastError != null)
        _buildStatusBanner(snap.lastError!, isError: true),
      if (snap.lastStatus != null) _buildStatusBanner(snap.lastStatus!),

      // Save location
      Card(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
          child: Row(
            children: [
              Container(
                width: 38,
                height: 38,
                decoration: BoxDecoration(
                  color: RlsendColors.softTint(
                    RlsendColors.primary,
                    brightness,
                  ),
                  borderRadius: BorderRadius.circular(10),
                ),
                child: const Icon(
                  Icons.folder_rounded,
                  color: RlsendColors.primary,
                  size: 20,
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      'Save location',
                      style: Theme.of(context).textTheme.bodySmall?.copyWith(
                            fontWeight: FontWeight.w600,
                          ),
                    ),
                    SelectableText(
                      snap.settings.outDir,
                      style: Theme.of(context).textTheme.bodyMedium,
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
      const SizedBox(height: 16),

      // Incoming requests
      if (snap.incomingOffers.isNotEmpty) ...[
        _buildSectionHeader('Incoming requests (${snap.incomingOffers.length})'),
        for (int i = 0; i < snap.incomingOffers.length; i++) ...[
          if (i > 0) const SizedBox(height: 10),
          _buildOfferCard(snap.incomingOffers[i], brightness),
        ],
        const SizedBox(height: 20),
      ],

      // Pair card
      Card(
        child: Padding(
          padding: const EdgeInsets.all(20),
          child: Column(
            children: [
              Text(
                'Pair this device',
                style: Theme.of(context).textTheme.titleMedium,
              ),
              const SizedBox(height: 4),
              Text(
                'Scan or copy the pairing URI to connect directly',
                style: Theme.of(context).textTheme.bodySmall,
              ),
              const SizedBox(height: 16),
              Container(
                padding: const EdgeInsets.all(12),
                decoration: BoxDecoration(
                  color: Colors.white,
                  borderRadius: BorderRadius.circular(14),
                  border: Border.all(color: RlsendColors.lightBorder),
                ),
                child: QrImageView(
                  data: snap.pairingUri,
                  size: 176,
                ),
              ),
              const SizedBox(height: 14),
              Container(
                width: double.infinity,
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 10,
                ),
                decoration: BoxDecoration(
                  color: RlsendColors.muted(brightness),
                  borderRadius: BorderRadius.circular(10),
                  border: Border.all(color: RlsendColors.border(brightness)),
                ),
                child: SelectableText(
                  snap.pairingUri,
                  textAlign: TextAlign.center,
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ),
              const SizedBox(height: 12),
              OutlinedButton.icon(
                onPressed: () {
                  Clipboard.setData(ClipboardData(text: snap.pairingUri));
                  _snack('Pairing URI copied');
                },
                icon: const Icon(Icons.copy_rounded, size: 18),
                label: const Text('Copy pairing URI'),
              ),
              const SizedBox(height: 12),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                alignment: WrapAlignment.center,
                children: [
                  _InfoChip(
                    label:
                        'LAN: ${snap.lanIps.isEmpty ? 'none' : snap.lanIps.join(', ')}',
                  ),
                  _InfoChip(
                    label: 'SHA-256: ${snap.fingerprint.substring(0, 16)}…',
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
      const SizedBox(height: 24),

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
                icon: const Icon(Icons.copy_rounded, size: 18),
                onPressed: () {
                  Clipboard.setData(ClipboardData(text: snap.texts[i].text));
                  _snack('Copied to clipboard');
                },
              ),
            ),
          ),
        ],
      const SizedBox(height: 24),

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
                  color: RlsendColors.softTint(
                    RlsendColors.success,
                    brightness,
                  ),
                  borderRadius: BorderRadius.circular(10),
                ),
                child: const Icon(
                  Icons.verified_user_rounded,
                  color: RlsendColors.success,
                  size: 18,
                ),
              ),
              title: Text(snap.trustedPeers[i].name),
              subtitle: Text(
                'sha256:${snap.trustedPeers[i].fingerprint.substring(0, 16)}',
              ),
              trailing: IconButton(
                tooltip: 'Remove trust',
                color: RlsendColors.destructive,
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
    return Card(
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(
          color: RlsendColors.primary.withValues(alpha: 0.45),
          width: 1.4,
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
                  width: 38,
                  height: 38,
                  decoration: BoxDecoration(
                    color: RlsendColors.softTint(
                      RlsendColors.amber,
                      brightness,
                    ),
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: Icon(
                    o.text != null
                        ? Icons.text_snippet_rounded
                        : Icons.move_to_inbox_rounded,
                    color: RlsendColors.amber,
                    size: 20,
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
                  icon: const Icon(Icons.check_rounded, size: 18),
                  label: const Text('Accept'),
                ),
                FilledButton.tonalIcon(
                  onPressed: () => api.respondOffer(
                    offerId: o.id,
                    accept: true,
                    trust: true,
                  ),
                  icon: const Icon(Icons.verified_user_rounded, size: 18),
                  label: const Text('Accept & Trust'),
                ),
                OutlinedButton.icon(
                  onPressed: () => api.respondOffer(
                    offerId: o.id,
                    accept: false,
                    trust: false,
                  ),
                  style: OutlinedButton.styleFrom(
                    foregroundColor: RlsendColors.destructive,
                    side: BorderSide(
                      color: RlsendColors.destructive.withValues(alpha: 0.45),
                    ),
                  ),
                  icon: const Icon(Icons.close_rounded, size: 18),
                  label: const Text('Reject'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildSettingsTab(api.EngineSnapshot snap) {
    final brightness = Theme.of(context).brightness;
    return _wrapContent([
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
                  prefixIcon: Icon(Icons.badge_outlined, size: 20),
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
                        prefixIcon: Icon(Icons.folder_outlined, size: 20),
                      ),
                    ),
                  ),
                  const SizedBox(width: 10),
                  IconButton.outlined(
                    tooltip: 'Choose folder',
                    style: IconButton.styleFrom(
                      minimumSize: const Size(48, 48),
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
                  prefixIcon: Icon(Icons.rule_folder_outlined, size: 20),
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
            ],
          ),
        ),
      ),
      const SizedBox(height: 22),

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
                      vertical: 4,
                    ),
                    decoration: BoxDecoration(
                      color: RlsendColors.softTint(
                        RlsendColors.primary,
                        brightness,
                      ),
                      borderRadius: BorderRadius.circular(999),
                    ),
                    child: Text(
                      '$_streams',
                      style: const TextStyle(
                        fontWeight: FontWeight.w700,
                        color: RlsendColors.primary,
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
                  prefixIcon: Icon(Icons.speed_rounded, size: 20),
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
          icon: const Icon(Icons.save_rounded, size: 18),
          label: const Text('Save settings'),
        ),
      ),
    ]);
  }
}

class _InfoChip extends StatelessWidget {
  const _InfoChip({required this.label});
  final String label;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
      decoration: BoxDecoration(
        color: RlsendColors.muted(brightness),
        borderRadius: BorderRadius.circular(999),
        border: Border.all(color: RlsendColors.border(brightness)),
      ),
      child: Text(
        label,
        style: Theme.of(context).textTheme.bodySmall?.copyWith(fontSize: 11.5),
      ),
    );
  }
}
