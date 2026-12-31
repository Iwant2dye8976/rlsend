import 'dart:io';

import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../rust/api.dart' as api;
import 'pair_device_card.dart';
import 'theme.dart';
import 'transfer_progress_panel.dart';

class ReceiveTab extends StatelessWidget {
  const ReceiveTab({
    super.key,
    required this.snap,
    this.progressOverride,
    required this.hasAllFilesAccess,
    required this.nameCtrl,
    required this.outDirCtrl,
    required this.conflict,
    required this.onRequestAllFilesAccess,
    required this.onConflictChanged,
    required this.onSaveSettings,
    required this.onRespondOffer,
    required this.onUntrustPeer,
    required this.onCopyMessage,
  });

  final api.EngineSnapshot snap;
  final api.ProgressView? progressOverride;
  final bool hasAllFilesAccess;
  final TextEditingController nameCtrl;
  final TextEditingController outDirCtrl;
  final String conflict;
  final VoidCallback onRequestAllFilesAccess;
  final ValueChanged<String> onConflictChanged;
  final VoidCallback onSaveSettings;
  final void Function(String offerId, bool accept, bool trust) onRespondOffer;
  final void Function(String fpHex) onUntrustPeer;
  final void Function(String text, String toast) onCopyMessage;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final warning = RlsendColors.warningColor(brightness);
    final success = RlsendColors.successColor(brightness);
    final danger = RlsendColors.dangerColor(brightness);
    final progress = progressOverride ?? snap.progress;
    final showReceiveProgress =
        progress != null && progress.direction == 'receive';

    return wrapTabContent([
      if (Platform.isAndroid && !hasAllFilesAccess) ...[
        Card(
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(14),
            side: BorderSide(color: warning.withValues(alpha: 0.45)),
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
                  onPressed: onRequestAllFilesAccess,
                  icon: const Icon(Icons.folder_shared_outlined, size: 18),
                  label: const Text('Save to public Downloads'),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 14),
      ],
      if (showReceiveProgress) ...[
        TransferProgressPanel(progress: progress),
        const SizedBox(height: 16),
      ],
      if (snap.incomingOffers.isNotEmpty) ...[
        SectionHeader('Incoming requests (${snap.incomingOffers.length})'),
        for (int i = 0; i < snap.incomingOffers.length; i++) ...[
          if (i > 0) const SizedBox(height: 10),
          _buildOfferCard(context, snap.incomingOffers[i], brightness),
        ],
        const SizedBox(height: 20),
      ],
      PairDeviceCard(
        pairingUri: snap.pairingUri,
        lanIps: snap.lanIps,
        port: snap.port,
        fingerprint: snap.fingerprint,
        onCopyUri: () => onCopyMessage(snap.pairingUri, 'Pairing URI copied'),
        onCopyAddress: (addr) => onCopyMessage(addr, 'Copied $addr'),
        onCopyFingerprint: () =>
            onCopyMessage(snap.fingerprint, 'Fingerprint copied'),
      ),
      const SizedBox(height: 22),
      _buildIdentityStorageSection(brightness),
      const SizedBox(height: 22),
      const SectionHeader('Received text snippets'),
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
                  onCopyMessage(snap.texts[i].text, 'Copied to clipboard');
                },
              ),
            ),
          ),
        ],
      const SizedBox(height: 22),
      const SectionHeader('Trusted devices'),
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
                'sha256:${snap.trustedPeers[i].fingerprint.length > 16 ? snap.trustedPeers[i].fingerprint.substring(0, 16) : snap.trustedPeers[i].fingerprint}',
              ),
              trailing: IconButton(
                tooltip: 'Remove trust',
                color: danger,
                icon: const Icon(Icons.delete_outline_rounded),
                onPressed: () => onUntrustPeer(snap.trustedPeers[i].fingerprint),
              ),
            ),
          ),
        ],
    ]);
  }

  Widget _buildOfferCard(
    BuildContext context,
    api.IncomingOfferView o,
    Brightness brightness,
  ) {
    final accent = RlsendColors.accent(brightness);
    final warning = RlsendColors.warningColor(brightness);
    final danger = RlsendColors.dangerColor(brightness);
    final shortFp = o.peerFp.length > 12 ? o.peerFp.substring(0, 12) : o.peerFp;
    return Card(
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(color: accent.withValues(alpha: 0.45), width: 1.25),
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
                        '${o.peerName} ($shortFp)',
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
                  onPressed: () => onRespondOffer(o.id, true, false),
                  icon: const Icon(Icons.check_rounded, size: 17),
                  label: const Text('Accept'),
                ),
                FilledButton.tonalIcon(
                  onPressed: () => onRespondOffer(o.id, true, true),
                  icon: const Icon(Icons.verified_user_outlined, size: 17),
                  label: const Text('Accept & Trust'),
                ),
                OutlinedButton.icon(
                  onPressed: () => onRespondOffer(o.id, false, false),
                  style: OutlinedButton.styleFrom(
                    foregroundColor: danger,
                    side: BorderSide(color: danger.withValues(alpha: 0.45)),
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
        const SectionHeader('Identity & Storage'),
        Card(
          child: Padding(
            padding: const EdgeInsets.all(18),
            child: Column(
              children: [
                TextField(
                  controller: nameCtrl,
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
                        controller: outDirCtrl,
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
                          outDirCtrl.text = uri.isScheme('file')
                              ? uri.toFilePath()
                              : uri.toString();
                        }
                      },
                    ),
                  ],
                ),
                const SizedBox(height: 14),
                DropdownButtonFormField<String>(
                  initialValue: conflict,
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
                  onChanged: (v) => onConflictChanged(v ?? 'rename'),
                ),
                const SizedBox(height: 16),
                Align(
                  alignment: Alignment.centerRight,
                  child: FilledButton.icon(
                    onPressed: onSaveSettings,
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
}
