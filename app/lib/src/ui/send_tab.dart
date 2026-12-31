import 'package:desktop_drop/desktop_drop.dart';
import 'package:flutter/material.dart';

import '../rust/api.dart' as api;
import 'file_icons.dart';
import 'theme.dart';
import 'transfer_progress_panel.dart';

class SendTab extends StatelessWidget {
  const SendTab({
    super.key,
    required this.snap,
    this.progressOverride,
    required this.dragging,
    this.preparing = false,
    required this.refreshingPeers,
    required this.selectedPaths,
    this.folderFilesCache = const {},
    this.expandedFolders = const {},
    this.excludedPaths = const {},
    required this.selectedScrollCtrl,
    required this.targetCtrl,
    required this.cancelledItemKeys,
    required this.isFolderPath,
    required this.basenameOf,
    required this.itemKeyForPath,
    required this.onDragEntered,
    required this.onDragExited,
    required this.onDropFiles,
    required this.onPickFiles,
    required this.onPickFolder,
    required this.onClearAll,
    required this.onRemovePath,
    this.onToggleSelectPath,
    this.onToggleSelectNestedFile,
    this.onToggleExpandFolder,
    required this.onCancelItem,
    required this.onRefreshPeers,
    required this.onSendTo,
    required this.onSendText,
  });

  final api.EngineSnapshot snap;
  final api.ProgressView? progressOverride;
  final bool dragging;
  final bool preparing;
  final bool refreshingPeers;
  final List<String> selectedPaths;
  final Map<String, List<String>> folderFilesCache;
  final Set<String> expandedFolders;
  final Set<String> excludedPaths;
  final ScrollController selectedScrollCtrl;
  final TextEditingController targetCtrl;
  final Set<String> cancelledItemKeys;
  final bool Function(String path) isFolderPath;
  final String Function(String path) basenameOf;
  final String Function(String path) itemKeyForPath;
  final VoidCallback onDragEntered;
  final VoidCallback onDragExited;
  final void Function(List<String> paths) onDropFiles;
  final VoidCallback onPickFiles;
  final VoidCallback onPickFolder;
  final VoidCallback onClearAll;
  final void Function(String path) onRemovePath;
  final void Function(String path, bool selected)? onToggleSelectPath;
  final void Function(String folderPath, String filePath, bool selected)?
      onToggleSelectNestedFile;
  final void Function(String folderPath)? onToggleExpandFolder;
  final void Function(TransferGroupItem item) onCancelItem;
  final VoidCallback onRefreshPeers;
  final void Function(String target, {String? pinFp}) onSendTo;
  final void Function(String target, {String? pinFp}) onSendText;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final accent = RlsendColors.accent(brightness);
    final danger = RlsendColors.dangerColor(brightness);
    final progress = progressOverride ?? snap.progress;
    final activeSendProgress =
        (progress != null && progress.direction == 'send') ? progress : null;

    // Match each selected path to at most one progress group in O(N) so identically named
    // files from different folders never collide and 1000+ file transfers stay smooth.
    final groups = activeSendProgress != null
        ? groupTransferFiles(activeSendProgress.files)
        : const <TransferGroupItem>[];
    final matchedGroups = <int, TransferGroupItem>{};
    final usedGroupIndices = <int>{};
    if (activeSendProgress != null && groups.isNotEmpty) {
      final indicesByKey = <String, List<int>>{};
      for (int g = 0; g < groups.length; g++) {
        indicesByKey.putIfAbsent(groups[g].key, () => []).add(g);
      }
      final cursorByKey = <String, int>{};
      for (int i = 0; i < selectedPaths.length; i++) {
        final key = itemKeyForPath(selectedPaths[i]);
        final bucket = indicesByKey[key];
        if (bucket == null) continue;
        final cursor = cursorByKey[key] ?? 0;
        if (cursor < bucket.length) {
          final g = bucket[cursor];
          matchedGroups[i] = groups[g];
          usedGroupIndices.add(g);
          cursorByKey[key] = cursor + 1;
        }
      }
    }
    final orphanGroups = activeSendProgress != null
        ? [
            for (int g = 0; g < groups.length; g++)
              if (!usedGroupIndices.contains(g)) groups[g],
          ]
        : const <TransferGroupItem>[];
    final totalRows = selectedPaths.length + orphanGroups.length;

    return wrapTabContent([
      DropTarget(
        onDragEntered: (_) => onDragEntered(),
        onDragExited: (_) => onDragExited(),
        onDragDone: (details) =>
            onDropFiles(details.files.map((f) => f.path).toList()),
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 160),
          padding: const EdgeInsets.all(20),
          decoration: BoxDecoration(
            color: dragging
                ? RlsendColors.softTint(accent, brightness)
                : RlsendColors.surface(brightness),
            borderRadius: BorderRadius.circular(14),
            border: Border.all(
              color: dragging ? accent : RlsendColors.border(brightness),
              width: dragging ? 1.8 : 1.15,
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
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
                      dragging
                          ? Icons.download_done_rounded
                          : Icons.file_upload_outlined,
                      size: 25,
                      color: accent,
                    ),
                  ),
                  const SizedBox(height: 10),
                  Text(
                    dragging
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
                        onPressed: onPickFiles,
                        icon: const Icon(Icons.note_add_outlined, size: 18),
                        label: const Text('Pick files'),
                      ),
                      OutlinedButton.icon(
                        onPressed: onPickFolder,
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
                      if (selectedPaths.isNotEmpty)
                        TextButton.icon(
                          onPressed: onClearAll,
                          style: TextButton.styleFrom(foregroundColor: danger),
                          icon: const Icon(
                            Icons.delete_outline_rounded,
                            size: 18,
                          ),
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
                if (preparing) ...[
                  const SizedBox(height: 8),
                  Row(
                    children: [
                      const SizedBox(
                        width: 14,
                        height: 14,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      ),
                      const SizedBox(width: 8),
                      Text(
                        'Preparing folder(s)... Send will enable when ready.',
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                    ],
                  ),
                ],
                const SizedBox(height: 8),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxHeight: 340),
                  child: Scrollbar(
                    controller: selectedScrollCtrl,
                    child: ListView.separated(
                      controller: selectedScrollCtrl,
                      shrinkWrap: true,
                      padding: const EdgeInsets.only(right: 6),
                      itemCount: totalRows,
                      separatorBuilder: (_, _) => const SizedBox(height: 7),
                      itemBuilder: (ctx, index) {
                        if (index < selectedPaths.length) {
                          final path = selectedPaths[index];
                          final group = matchedGroups[index];
                          if (activeSendProgress != null && group != null) {
                            return TransferGroupRow(
                              item: group,
                              bytesPerSec:
                                  activeSendProgress.bytesPerSec.toDouble(),
                              paused: activeSendProgress.paused,
                              cancelled: cancelledItemKeys.contains(group.key),
                              onCancel: () => onCancelItem(group),
                            );
                          }
                          return _buildSelectedPathRow(
                            context,
                            path,
                            brightness,
                            queuedHint: activeSendProgress != null,
                          );
                        }
                        final orphan =
                            orphanGroups[index - selectedPaths.length];
                        return TransferGroupRow(
                          item: orphan,
                          bytesPerSec:
                              activeSendProgress!.bytesPerSec.toDouble(),
                          paused: activeSendProgress.paused,
                          cancelled: cancelledItemKeys.contains(orphan.key),
                          onCancel: () => onCancelItem(orphan),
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
      SectionHeader(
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
              onPressed: refreshingPeers ? null : onRefreshPeers,
              icon: refreshingPeers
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
          _buildPeerCard(context, snap.peers[i], brightness),
        ],
      const SizedBox(height: 22),
      const SectionHeader('Manual address or pairing URI'),
      Card(
        child: Padding(
          padding: const EdgeInsets.all(14),
          child: Row(
            children: [
              Expanded(
                child: TextField(
                  controller: targetCtrl,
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
                onPressed: () => onSendText(targetCtrl.text.trim()),
              ),
              const SizedBox(width: 8),
              FilledButton.icon(
                onPressed:
                    preparing ? null : () => onSendTo(targetCtrl.text.trim()),
                icon: const Icon(Icons.north_east_rounded, size: 17),
                label: Text(preparing ? 'Preparing...' : 'Send'),
              ),
            ],
          ),
        ),
      ),
    ]);
  }

  Widget _buildSelectedPathRow(
    BuildContext context,
    String path,
    Brightness brightness, {
    bool queuedHint = false,
  }) {
    final isFolder = isFolderPath(path);
    final name = basenameOf(path);
    final nested = isFolder ? folderFilesCache[path] : null;
    final expanded = isFolder && expandedFolders.contains(path);
    final includedCount = nested == null
        ? 0
        : nested.where((f) => !excludedPaths.contains(f)).length;
    final bool? checkValue = isFolder && nested != null && nested.isNotEmpty
        ? (includedCount == 0
            ? false
            : includedCount == nested.length
                ? true
                : null)
        : !excludedPaths.contains(path);
    final visual = visualForItem(
      name,
      isFolder: isFolder,
      brightness: brightness,
      expanded: expanded,
    );
    final folderSubtitle = isFolder && nested != null
        ? '$includedCount/${nested.length} files selected · $path'
        : (queuedHint ? 'Added · send again to transfer · $path' : path);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
      decoration: BoxDecoration(
        color: RlsendColors.muted(brightness),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: RlsendColors.border(brightness)),
      ),
      child: Column(
        children: [
          Row(
            children: [
              if (onToggleSelectPath != null)
                Checkbox(
                  tristate: isFolder && nested != null && nested.isNotEmpty,
                  value: checkValue,
                  visualDensity: VisualDensity.compact,
                  onChanged: (v) => onToggleSelectPath!(path, v ?? false),
                ),
              Container(
                width: 32,
                height: 32,
                decoration: BoxDecoration(
                  color: RlsendColors.softTint(visual.color, brightness),
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Icon(visual.icon, color: visual.color, size: 17),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: InkWell(
                  onTap: isFolder && nested != null && onToggleExpandFolder != null
                      ? () => onToggleExpandFolder!(path)
                      : null,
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
                        folderSubtitle,
                        style: Theme.of(context).textTheme.bodySmall?.copyWith(
                              fontSize: 11.5,
                            ),
                        overflow: TextOverflow.ellipsis,
                      ),
                    ],
                  ),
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
              if (isFolder && nested != null && onToggleExpandFolder != null)
                IconButton(
                  tooltip: expanded ? 'Collapse folder' : 'Choose files in folder',
                  style: IconButton.styleFrom(
                    minimumSize: const Size(32, 32),
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  ),
                  icon: Icon(
                    expanded
                        ? Icons.expand_less_rounded
                        : Icons.expand_more_rounded,
                    size: 18,
                  ),
                  onPressed: () => onToggleExpandFolder!(path),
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
                onPressed: () => onRemovePath(path),
              ),
            ],
          ),
          if (expanded && nested != null && nested.isNotEmpty) ...[
            const Divider(),
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 180),
              child: ListView.builder(
                shrinkWrap: true,
                itemCount: nested.length,
                itemBuilder: (ctx, idx) {
                  final f = nested[idx];
                  final rel = f.startsWith(path)
                      ? f.substring(path.length).replaceFirst(RegExp(r'^[\\/]+'), '')
                      : basenameOf(f);
                  final checked = !excludedPaths.contains(f);
                  return CheckboxListTile(
                    dense: true,
                    contentPadding: const EdgeInsets.only(left: 24, right: 8),
                    controlAffinity: ListTileControlAffinity.leading,
                    value: checked,
                    title: Text(
                      rel,
                      style: Theme.of(context).textTheme.bodySmall?.copyWith(
                            color: RlsendColors.fg(brightness),
                          ),
                      overflow: TextOverflow.ellipsis,
                    ),
                    onChanged: onToggleSelectNestedFile == null
                        ? null
                        : (v) =>
                            onToggleSelectNestedFile!(path, f, v ?? false),
                  );
                },
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildPeerCard(
    BuildContext context,
    api.PeerView p,
    Brightness brightness,
  ) {
    final accent = RlsendColors.accent(brightness);
    final trustedColor = RlsendColors.successColor(brightness);
    final shortFp = p.fingerprint.length > 12
        ? p.fingerprint.substring(0, 12)
        : p.fingerprint;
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
              child: Icon(Icons.devices_rounded, color: accent, size: 19),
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
                    '${p.ip}:${p.port} · ${p.source} · $shortFp',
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
              onPressed: () =>
                  onSendText('${p.ip}:${p.port}', pinFp: p.fingerprint),
            ),
            const SizedBox(width: 8),
            FilledButton.icon(
              onPressed: preparing
                  ? null
                  : () => onSendTo('${p.ip}:${p.port}', pinFp: p.fingerprint),
              icon: const Icon(Icons.north_east_rounded, size: 16),
              label: Text(preparing ? 'Preparing...' : 'Send'),
            ),
          ],
        ),
      ),
    );
  }
}
