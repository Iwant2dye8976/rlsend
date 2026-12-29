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
      theme: ThemeData(
        colorSchemeSeed: Colors.teal,
        useMaterial3: true,
      ),
      darkTheme: ThemeData(
        colorSchemeSeed: Colors.teal,
        brightness: Brightness.dark,
        useMaterial3: true,
      ),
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
        const Duration(milliseconds: 300),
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
      if (!_selectedPaths.contains(dir)) _selectedPaths.add(dir);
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
            border: OutlineInputBorder(),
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

  String _fmtBytes(num b) {
    if (b >= 1 << 30) return '${(b / (1 << 30)).toStringAsFixed(2)} GiB';
    if (b >= 1 << 20) return '${(b / (1 << 20)).toStringAsFixed(2)} MiB';
    if (b >= 1 << 10) return '${(b / (1 << 10)).toStringAsFixed(1)} KiB';
    return '${b.toInt()} B';
  }

  @override
  Widget build(BuildContext context) {
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final snap = _snap;
    final offerBadge = snap?.incomingOffers.length ?? 0;

    final body = _error != null
        ? Center(
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: SelectableText(_error!),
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
      const NavigationDestination(
        icon: Icon(Icons.upload_file),
        label: 'Send',
      ),
      NavigationDestination(
        icon: Badge(
          isLabelVisible: offerBadge > 0,
          label: Text('$offerBadge'),
          child: const Icon(Icons.download),
        ),
        label: 'Receive',
      ),
      const NavigationDestination(
        icon: Icon(Icons.settings),
        label: 'Settings',
      ),
    ];

    return Scaffold(
      appBar: AppBar(
        title: const Text('rlsend'),
        actions: [
          if (snap != null && snap.ready)
            Padding(
              padding: const EdgeInsets.only(right: 16),
              child: Center(
                child: Text(
                  '${snap.settings.deviceName} · :${snap.port}',
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ),
            ),
        ],
      ),
      body: Row(
        children: [
          if (wide)
            NavigationRail(
              selectedIndex: _tab,
              onDestinationSelected: (i) => setState(() => _tab = i),
              labelType: NavigationRailLabelType.all,
              destinations: [
                const NavigationRailDestination(
                  icon: Icon(Icons.upload_file),
                  label: Text('Send'),
                ),
                NavigationRailDestination(
                  icon: Badge(
                    isLabelVisible: offerBadge > 0,
                    label: Text('$offerBadge'),
                    child: const Icon(Icons.download),
                  ),
                  label: const Text('Receive'),
                ),
                const NavigationRailDestination(
                  icon: Icon(Icons.settings),
                  label: Text('Settings'),
                ),
              ],
            ),
          Expanded(child: body),
        ],
      ),
      bottomNavigationBar: wide
          ? null
          : NavigationBar(
              selectedIndex: _tab,
              onDestinationSelected: (i) => setState(() => _tab = i),
              destinations: destinations,
            ),
    );
  }

  Widget _buildProgressCard(api.ProgressView p) {
    final total = p.totalBytes.toDouble();
    final done = p.doneBytes.toDouble();
    final frac = total > 0 ? (done / total).clamp(0.0, 1.0) : 0.0;
    return Card(
      color: Theme.of(context).colorScheme.primaryContainer,
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              '${p.direction == 'send' ? 'Sending to' : 'Receiving from'} ${p.peerName}',
              style: Theme.of(context).textTheme.titleSmall,
            ),
            const SizedBox(height: 8),
            LinearProgressIndicator(value: frac),
            const SizedBox(height: 8),
            Wrap(
              spacing: 12,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text('${_fmtBytes(done)} / ${_fmtBytes(total)}'),
                Text('${_fmtBytes(p.bytesPerSec.toDouble())}/s'),
                TextButton.icon(
                  onPressed: () => api.setPaused(paused: !p.paused),
                  icon: Icon(p.paused ? Icons.play_arrow : Icons.pause),
                  label: Text(p.paused ? 'Resume' : 'Pause'),
                ),
                TextButton.icon(
                  onPressed: () => api.cancelTransfer(),
                  icon: const Icon(Icons.cancel),
                  label: const Text('Cancel'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildSendTab(api.EngineSnapshot snap) {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        if (snap.progress != null) _buildProgressCard(snap.progress!),
        if (snap.lastError != null)
          Card(
            color: Theme.of(context).colorScheme.errorContainer,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Text(snap.lastError!),
            ),
          ),
        if (snap.lastStatus != null)
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: Text(
              snap.lastStatus!,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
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
          child: Container(
            padding: const EdgeInsets.all(20),
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(12),
              border: Border.all(
                color: _dragging
                    ? Theme.of(context).colorScheme.primary
                    : Theme.of(context).dividerColor,
                width: _dragging ? 2 : 1,
              ),
            ),
            child: Column(
              children: [
                const Icon(Icons.drive_folder_upload, size: 36),
                const SizedBox(height: 8),
                const Text('Drop files, folders, or archives here'),
                const SizedBox(height: 12),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  alignment: WrapAlignment.center,
                  children: [
                    FilledButton.icon(
                      onPressed: _pickFiles,
                      icon: const Icon(Icons.insert_drive_file),
                      label: const Text('Pick files'),
                    ),
                    OutlinedButton.icon(
                      onPressed: _pickFolder,
                      icon: const Icon(Icons.folder),
                      label: const Text('Pick folder'),
                    ),
                    if (_selectedPaths.isNotEmpty)
                      TextButton(
                        onPressed: () => setState(_selectedPaths.clear),
                        child: const Text('Clear'),
                      ),
                  ],
                ),
                if (_selectedPaths.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  ..._selectedPaths.map(
                    (p) => ListTile(
                      dense: true,
                      leading: const Icon(Icons.attachment, size: 18),
                      title: Text(p, overflow: TextOverflow.ellipsis),
                      trailing: IconButton(
                        icon: const Icon(Icons.close, size: 18),
                        onPressed: () =>
                            setState(() => _selectedPaths.remove(p)),
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
        const SizedBox(height: 20),
        Text(
          snap.peers.isEmpty
              ? 'Nearby devices (auto-detecting...)'
              : 'Nearby devices (${snap.peers.length} detected)',
          style: Theme.of(context).textTheme.titleMedium,
        ),
        const SizedBox(height: 8),
        if (snap.peers.isEmpty)
          const Card(
            child: Padding(
              padding: EdgeInsets.all(16),
              child: Text(
                'Searching LAN via mDNS & UDP broadcast. Use manual address or pairing URI below if needed.',
              ),
            ),
          )
        else
          ...snap.peers.map(
            (p) => Card(
              child: ListTile(
                leading: Icon(
                  p.trusted ? Icons.verified_user : Icons.devices,
                ),
                title: Text(p.name),
                subtitle: Text(
                  '${p.ip}:${p.port} · ${p.source} · ${p.fingerprint.substring(0, 12)}',
                ),
                trailing: Wrap(
                  spacing: 4,
                  children: [
                    IconButton(
                      tooltip: 'Send text',
                      icon: const Icon(Icons.text_snippet),
                      onPressed: () => _sendTextDialog(
                        '${p.ip}:${p.port}',
                        pinFp: p.fingerprint,
                      ),
                    ),
                    FilledButton(
                      onPressed: () => _sendTo(
                        '${p.ip}:${p.port}',
                        pinFp: p.fingerprint,
                      ),
                      child: const Text('Send'),
                    ),
                  ],
                ),
              ),
            ),
          ),
        const SizedBox(height: 20),
        Text(
          'Manual address or pairing URI',
          style: Theme.of(context).textTheme.titleMedium,
        ),
        const SizedBox(height: 8),
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _targetCtrl,
                decoration: const InputDecoration(
                  hintText: '192.168.1.10:41234 or rlsend://pair?...',
                  border: OutlineInputBorder(),
                ),
              ),
            ),
            const SizedBox(width: 8),
            IconButton.outlined(
              tooltip: 'Send text',
              icon: const Icon(Icons.text_snippet),
              onPressed: () => _sendTextDialog(_targetCtrl.text.trim()),
            ),
            const SizedBox(width: 8),
            FilledButton(
              onPressed: () => _sendTo(_targetCtrl.text.trim()),
              child: const Text('Send'),
            ),
          ],
        ),
      ],
    );
  }

  Widget _buildReceiveTab(api.EngineSnapshot snap) {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        if (Platform.isAndroid && !_hasAllFilesAccess)
          Card(
            color: Theme.of(context).colorScheme.tertiaryContainer,
            child: Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    'Saving to app-private folder',
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                  const SizedBox(height: 4),
                  const Text(
                    'Grant "All files access" so received files appear directly in your public Download/rlsend folder.',
                  ),
                  const SizedBox(height: 8),
                  FilledButton.icon(
                    onPressed: () =>
                        _storageChannel.invokeMethod('requestAllFilesAccess'),
                    icon: const Icon(Icons.folder_shared),
                    label: const Text('Save to public Downloads'),
                  ),
                ],
              ),
            ),
          ),
        if (snap.lastError != null)
          Card(
            color: Theme.of(context).colorScheme.errorContainer,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Text(snap.lastError!),
            ),
          ),
        Card(
          child: ListTile(
            dense: true,
            leading: const Icon(Icons.folder),
            title: const Text('Save location'),
            subtitle: SelectableText(snap.settings.outDir),
          ),
        ),
        if (snap.lastStatus != null)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 6),
            child: Text(
              snap.lastStatus!,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
        if (snap.incomingOffers.isNotEmpty) ...[
          Text(
            'Incoming requests',
            style: Theme.of(context).textTheme.titleMedium,
          ),
          const SizedBox(height: 8),
          ...snap.incomingOffers.map(
            (o) => Card(
              color: Theme.of(context).colorScheme.secondaryContainer,
              child: Padding(
                padding: const EdgeInsets.all(14),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      '${o.peerName} (${o.peerFp.substring(0, 12)})',
                      style: Theme.of(context).textTheme.titleSmall,
                    ),
                    const SizedBox(height: 4),
                    Text(
                      o.text != null
                          ? 'Text: ${o.text}'
                          : '${o.files.length} file(s) · ${_fmtBytes(o.totalBytes.toDouble())}',
                    ),
                    const SizedBox(height: 10),
                    Wrap(
                      spacing: 8,
                      children: [
                        FilledButton(
                          onPressed: () => api.respondOffer(
                            offerId: o.id,
                            accept: true,
                            trust: false,
                          ),
                          child: const Text('Accept'),
                        ),
                        FilledButton.tonal(
                          onPressed: () => api.respondOffer(
                            offerId: o.id,
                            accept: true,
                            trust: true,
                          ),
                          child: const Text('Accept & Trust'),
                        ),
                        OutlinedButton(
                          onPressed: () => api.respondOffer(
                            offerId: o.id,
                            accept: false,
                            trust: false,
                          ),
                          child: const Text('Reject'),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ),
          const SizedBox(height: 16),
        ],
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              children: [
                Text(
                  'Pair this device',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 12),
                Container(
                  color: Colors.white,
                  padding: const EdgeInsets.all(10),
                  child: QrImageView(
                    data: snap.pairingUri,
                    size: 180,
                  ),
                ),
                const SizedBox(height: 12),
                SelectableText(
                  snap.pairingUri,
                  textAlign: TextAlign.center,
                  style: Theme.of(context).textTheme.bodySmall,
                ),
                const SizedBox(height: 8),
                OutlinedButton.icon(
                  onPressed: () {
                    Clipboard.setData(ClipboardData(text: snap.pairingUri));
                    _snack('Pairing URI copied');
                  },
                  icon: const Icon(Icons.copy),
                  label: const Text('Copy pairing URI'),
                ),
                const SizedBox(height: 8),
                Text(
                  'LAN IPs: ${snap.lanIps.isEmpty ? 'none' : snap.lanIps.join(', ')}',
                  style: Theme.of(context).textTheme.bodySmall,
                ),
                Text(
                  'SHA-256: ${snap.fingerprint.substring(0, 24)}…',
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 16),
        Text(
          'Received text snippets',
          style: Theme.of(context).textTheme.titleMedium,
        ),
        const SizedBox(height: 8),
        if (snap.texts.isEmpty)
          const Card(
            child: Padding(
              padding: EdgeInsets.all(16),
              child: Text('No text snippets received yet.'),
            ),
          )
        else
          ...snap.texts.map(
            (t) => Card(
              child: ListTile(
                title: SelectableText(t.text),
                subtitle: Text('From ${t.peerName}'),
                trailing: IconButton(
                  icon: const Icon(Icons.copy),
                  onPressed: () {
                    Clipboard.setData(ClipboardData(text: t.text));
                    _snack('Copied to clipboard');
                  },
                ),
              ),
            ),
          ),
        const SizedBox(height: 16),
        Text('Trusted devices', style: Theme.of(context).textTheme.titleMedium),
        const SizedBox(height: 8),
        if (snap.trustedPeers.isEmpty)
          const Card(
            child: Padding(
              padding: EdgeInsets.all(16),
              child: Text('No trusted devices yet.'),
            ),
          )
        else
          ...snap.trustedPeers.map(
            (t) => Card(
              child: ListTile(
                leading: const Icon(Icons.verified_user),
                title: Text(t.name),
                subtitle: Text('sha256:${t.fingerprint.substring(0, 16)}'),
                trailing: IconButton(
                  tooltip: 'Remove trust',
                  icon: const Icon(Icons.delete_outline),
                  onPressed: () => api.untrustPeer(fpHex: t.fingerprint),
                ),
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildSettingsTab(api.EngineSnapshot snap) {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        TextField(
          controller: _nameCtrl,
          decoration: const InputDecoration(
            labelText: 'Device name',
            border: OutlineInputBorder(),
          ),
        ),
        const SizedBox(height: 12),
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _outDirCtrl,
                decoration: const InputDecoration(
                  labelText: 'Receive folder',
                  border: OutlineInputBorder(),
                ),
              ),
            ),
            const SizedBox(width: 8),
            IconButton.outlined(
              icon: const Icon(Icons.folder_open),
              onPressed: () async {
                final uri = await FilePicker.pickDirectory();
                if (uri != null) {
                  _outDirCtrl.text =
                      uri.isScheme('file') ? uri.toFilePath() : uri.toString();
                }
              },
            ),
          ],
        ),
        const SizedBox(height: 12),
        DropdownButtonFormField<String>(
          initialValue: _conflict,
          decoration: const InputDecoration(
            labelText: 'Conflict policy',
            border: OutlineInputBorder(),
          ),
          items: const [
            DropdownMenuItem(value: 'rename', child: Text('Rename')),
            DropdownMenuItem(value: 'overwrite', child: Text('Overwrite')),
            DropdownMenuItem(value: 'skip', child: Text('Skip')),
            DropdownMenuItem(value: 'ask', child: Text('Ask')),
          ],
          onChanged: (v) => setState(() => _conflict = v ?? 'rename'),
        ),
        const SizedBox(height: 16),
        Text('Max parallel TCP streams: $_streams'),
        Slider(
          value: _streams.toDouble(),
          min: 1,
          max: 16,
          divisions: 15,
          label: '$_streams',
          onChanged: (v) => setState(() => _streams = v.round()),
        ),
        SwitchListTile(
          title: const Text('Fast zstd compression'),
          subtitle: const Text('Auto-skips already-compressed files & media'),
          value: _compress,
          onChanged: (v) => setState(() => _compress = v),
        ),
        TextField(
          controller: _maxKbpsCtrl,
          keyboardType: TextInputType.number,
          decoration: const InputDecoration(
            labelText: 'Bandwidth limit (KB/s, 0 = unlimited)',
            border: OutlineInputBorder(),
          ),
        ),
        const SizedBox(height: 16),
        FilledButton.icon(
          onPressed: _saveSettings,
          icon: const Icon(Icons.save),
          label: const Text('Save settings'),
        ),
      ],
    );
  }
}
