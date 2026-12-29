import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../rust/api.dart' as api;
import 'theme.dart';

String formatBytes(num b) {
  if (b >= 1 << 30) return '${(b / (1 << 30)).toStringAsFixed(2)} GiB';
  if (b >= 1 << 20) return '${(b / (1 << 20)).toStringAsFixed(2)} MiB';
  if (b >= 1 << 10) return '${(b / (1 << 10)).toStringAsFixed(1)} KiB';
  return '${b.toInt()} B';
}

String formatEta(
  int? secs, {
  bool paused = false,
  bool completed = false,
}) {
  if (completed) return 'Done';
  if (paused) return 'Paused';
  if (secs == null) return 'Calculating...';
  if (secs <= 0) return '< 1s left';
  if (secs < 60) return '${secs}s left';
  final h = secs ~/ 3600;
  final m = (secs % 3600) ~/ 60;
  final s = secs % 60;
  if (h > 0) return '${h}h ${m.toString().padLeft(2, '0')}m left';
  return '${m}m ${s.toString().padLeft(2, '0')}s left';
}

int? estimateItemEta({
  required double remainingBytes,
  required double bytesPerSec,
  required bool paused,
  required bool completed,
}) {
  if (completed) return 0;
  if (paused) return null;
  if (remainingBytes <= 0) return 0;
  if (bytesPerSec <= 0) return null;
  return (remainingBytes / bytesPerSec).ceil();
}

/// Top-level transfer unit: either a standalone file or a folder containing nested files.
class TransferGroupItem {
  TransferGroupItem({
    required this.name,
    required this.isFolder,
    required this.files,
  });

  final String name;
  final bool isFolder;
  final List<api.FileProgressView> files;

  double get doneBytes =>
      files.fold(0.0, (acc, f) => acc + f.doneBytes.toDouble());
  double get totalBytes =>
      files.fold(0.0, (acc, f) => acc + f.totalBytes.toDouble());
  int get doneFiles => files.where((f) => f.completed).length;
  int get totalFiles => files.length;
  bool get completed => files.isNotEmpty && files.every((f) => f.completed);
  double get fraction {
    final t = totalBytes;
    if (t <= 0) return completed ? 1.0 : 0.0;
    return (doneBytes / t).clamp(0.0, 1.0);
  }
}

/// Groups flat file progress entries into separate standalone file items and folder items.
List<TransferGroupItem> groupTransferFiles(List<api.FileProgressView> files) {
  final groups = <String, TransferGroupItem>{};
  final order = <String>[];

  for (final f in files) {
    final normalized = f.relPath.replaceAll('\\', '/');
    final slashIdx = normalized.indexOf('/');
    final isFolder = slashIdx > 0;
    final key = isFolder
        ? 'dir:${normalized.substring(0, slashIdx)}'
        : 'file:$normalized';
    final displayName = isFolder ? normalized.substring(0, slashIdx) : normalized;

    final existing = groups[key];
    if (existing != null) {
      existing.files.add(f);
    } else {
      order.add(key);
      groups[key] = TransferGroupItem(
        name: displayName,
        isFolder: isFolder,
        files: [f],
      );
    }
  }
  return order.map((k) => groups[k]!).toList();
}

const _tabular = [FontFeature.tabularFigures()];

class TransferProgressPanel extends StatefulWidget {
  const TransferProgressPanel({
    super.key,
    required this.progress,
    required this.onTogglePause,
    required this.onCancel,
  });

  final api.ProgressView progress;
  final VoidCallback onTogglePause;
  final VoidCallback onCancel;

  @override
  State<TransferProgressPanel> createState() => _TransferProgressPanelState();
}

class _TransferProgressPanelState extends State<TransferProgressPanel> {
  final Set<String> _expandedFolders = {};

  @override
  Widget build(BuildContext context) {
    final p = widget.progress;
    final brightness = Theme.of(context).brightness;
    final isSend = p.direction == 'send';
    final total = p.totalBytes.toDouble();
    final done = p.doneBytes.toDouble();
    final frac = total > 0 ? (done / total).clamp(0.0, 1.0) : 0.0;
    final pct = (frac * 100).round();
    final speed = p.bytesPerSec.toDouble();
    final isComplete = p.totalFiles > 0 && p.doneFiles >= p.totalFiles;

    final accent = isComplete
        ? RlsendColors.success
        : p.paused
            ? RlsendColors.amber
            : RlsendColors.primary;

    final etaText = formatEta(
      p.etaSecs?.toInt(),
      paused: p.paused,
      completed: isComplete,
    );

    final groups = groupTransferFiles(p.files);
    final borderColor = accent.withValues(alpha: brightness == Brightness.dark ? 0.5 : 0.35);

    return Card(
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(color: borderColor, width: 1.4),
      ),
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            // Header row: icon + title + percentage pill
            Row(
              children: [
                Container(
                  width: 38,
                  height: 38,
                  decoration: BoxDecoration(
                    color: RlsendColors.softTint(accent, brightness),
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: Icon(
                    isComplete
                        ? Icons.check_circle_outline
                        : p.paused
                            ? Icons.pause_circle_outline
                            : isSend
                                ? Icons.north_east_rounded
                                : Icons.south_west_rounded,
                    color: accent,
                    size: 20,
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        isComplete
                            ? (isSend ? 'Transfer sent' : 'Transfer received')
                            : (isSend
                                ? 'Sending to ${p.peerName}'
                                : 'Receiving from ${p.peerName}'),
                        style: Theme.of(context).textTheme.titleSmall,
                        overflow: TextOverflow.ellipsis,
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '${p.doneFiles} of ${p.totalFiles} file(s) · ${formatBytes(done)} / ${formatBytes(total)}',
                        style: Theme.of(context).textTheme.bodySmall?.copyWith(
                              fontFeatures: _tabular,
                            ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                _MetricPill(
                  label: '$pct%',
                  color: accent,
                  bold: true,
                ),
              ],
            ),
            const SizedBox(height: 14),

            // Overall flat rounded progress bar
            _FlatProgressBar(
              value: frac,
              color: accent,
              height: 10,
            ),
            const SizedBox(height: 12),

            // Metrics & actions row
            Wrap(
              spacing: 8,
              runSpacing: 8,
              crossAxisAlignment: WrapCrossAlignment.center,
              alignment: WrapAlignment.spaceBetween,
              children: [
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  children: [
                    _MetricPill(
                      icon: Icons.speed_rounded,
                      label: '${formatBytes(speed)}/s',
                      color: RlsendColors.primary,
                    ),
                    _MetricPill(
                      icon: isComplete
                          ? Icons.check_rounded
                          : p.paused
                              ? Icons.pause_rounded
                              : Icons.schedule_rounded,
                      label: etaText,
                      color: isComplete
                          ? RlsendColors.success
                          : p.paused
                              ? RlsendColors.amber
                              : RlsendColors.mutedFg(brightness),
                    ),
                  ],
                ),
                if (isSend)
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      OutlinedButton.icon(
                        onPressed: widget.onTogglePause,
                        style: OutlinedButton.styleFrom(
                          minimumSize: const Size(0, 36),
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 8,
                          ),
                        ),
                        icon: Icon(
                          p.paused ? Icons.play_arrow_rounded : Icons.pause_rounded,
                          size: 18,
                        ),
                        label: Text(p.paused ? 'Resume' : 'Pause'),
                      ),
                      OutlinedButton.icon(
                        onPressed: widget.onCancel,
                        style: OutlinedButton.styleFrom(
                          minimumSize: const Size(0, 36),
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 8,
                          ),
                          foregroundColor: RlsendColors.destructive,
                          side: BorderSide(
                            color: RlsendColors.destructive.withValues(alpha: 0.4),
                          ),
                        ),
                        icon: const Icon(Icons.close_rounded, size: 18),
                        label: const Text('Cancel'),
                      ),
                    ],
                  ),
              ],
            ),

            // Per-file and per-folder separated transfer progress rows
            if (groups.isNotEmpty) ...[
              const SizedBox(height: 14),
              const Divider(),
              const SizedBox(height: 12),
              Row(
                children: [
                  Text(
                    'Items (${groups.length})',
                    style: Theme.of(context).textTheme.bodySmall?.copyWith(
                          fontWeight: FontWeight.w600,
                        ),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              for (int i = 0; i < groups.length; i++) ...[
                if (i > 0) const SizedBox(height: 8),
                _buildGroupRow(
                  groups[i],
                  bytesPerSec: speed,
                  paused: p.paused,
                  brightness: brightness,
                ),
              ],
            ],
          ],
        ),
      ),
    );
  }

  Widget _buildGroupRow(
    TransferGroupItem item, {
    required double bytesPerSec,
    required bool paused,
    required Brightness brightness,
  }) {
    final isExpanded = _expandedFolders.contains(item.name);
    final accent = item.completed
        ? RlsendColors.success
        : paused
            ? RlsendColors.amber
            : (item.isFolder ? RlsendColors.primary : RlsendColors.amber);
    final etaSecs = estimateItemEta(
      remainingBytes: math.max(0, item.totalBytes - item.doneBytes),
      bytesPerSec: bytesPerSec,
      paused: paused,
      completed: item.completed,
    );
    final pct = (item.fraction * 100).round();

    return Container(
      decoration: BoxDecoration(
        color: RlsendColors.muted(brightness),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: RlsendColors.border(brightness)),
      ),
      child: Column(
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(10),
            onTap: item.isFolder
                ? () {
                    setState(() {
                      if (isExpanded) {
                        _expandedFolders.remove(item.name);
                      } else {
                        _expandedFolders.add(item.name);
                      }
                    });
                  }
                : null,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Container(
                        width: 30,
                        height: 30,
                        decoration: BoxDecoration(
                          color: RlsendColors.softTint(accent, brightness),
                          borderRadius: BorderRadius.circular(8),
                        ),
                        child: Icon(
                          item.completed
                              ? Icons.check_rounded
                              : item.isFolder
                                  ? Icons.folder_rounded
                                  : Icons.insert_drive_file_rounded,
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
                              item.name,
                              style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                                    fontWeight: FontWeight.w600,
                                  ),
                              overflow: TextOverflow.ellipsis,
                            ),
                            Text(
                              item.isFolder
                                  ? '${item.doneFiles}/${item.totalFiles} files · ${formatBytes(item.doneBytes)} / ${formatBytes(item.totalBytes)}'
                                  : '${formatBytes(item.doneBytes)} / ${formatBytes(item.totalBytes)}',
                              style: Theme.of(context).textTheme.bodySmall?.copyWith(
                                    fontSize: 11.5,
                                    fontFeatures: _tabular,
                                  ),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 8),
                      Column(
                        crossAxisAlignment: CrossAxisAlignment.end,
                        children: [
                          Text(
                            '$pct%',
                            style: TextStyle(
                              fontSize: 12.5,
                              fontWeight: FontWeight.w700,
                              color: accent,
                              fontFeatures: _tabular,
                            ),
                          ),
                          Text(
                            formatEta(
                              etaSecs,
                              paused: paused,
                              completed: item.completed,
                            ),
                            style: Theme.of(context).textTheme.bodySmall?.copyWith(
                                  fontSize: 11,
                                  fontFeatures: _tabular,
                                ),
                          ),
                        ],
                      ),
                      if (item.isFolder) ...[
                        const SizedBox(width: 4),
                        Icon(
                          isExpanded
                              ? Icons.expand_less_rounded
                              : Icons.expand_more_rounded,
                          size: 20,
                          color: RlsendColors.mutedFg(brightness),
                        ),
                      ],
                    ],
                  ),
                  const SizedBox(height: 8),
                  _FlatProgressBar(
                    value: item.fraction,
                    color: accent,
                    height: 6,
                  ),
                ],
              ),
            ),
          ),
          if (item.isFolder && isExpanded) ...[
            Divider(color: RlsendColors.border(brightness)),
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 8, 12, 10),
              child: Column(
                children: [
                  for (int j = 0; j < item.files.length; j++) ...[
                    if (j > 0) const SizedBox(height: 8),
                    _buildNestedFileRow(
                      item.files[j],
                      bytesPerSec: bytesPerSec,
                      paused: paused,
                      brightness: brightness,
                    ),
                  ],
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildNestedFileRow(
    api.FileProgressView f, {
    required double bytesPerSec,
    required bool paused,
    required Brightness brightness,
  }) {
    final normalized = f.relPath.replaceAll('\\', '/');
    final slashIdx = normalized.indexOf('/');
    final subPath = slashIdx >= 0 ? normalized.substring(slashIdx + 1) : normalized;
    final done = f.doneBytes.toDouble();
    final total = f.totalBytes.toDouble();
    final frac = total > 0 ? (done / total).clamp(0.0, 1.0) : (f.completed ? 1.0 : 0.0);
    final accent = f.completed
        ? RlsendColors.success
        : paused
            ? RlsendColors.amber
            : RlsendColors.amber;
    final etaSecs = estimateItemEta(
      remainingBytes: math.max(0, total - done),
      bytesPerSec: bytesPerSec,
      paused: paused,
      completed: f.completed,
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Icon(
              f.completed ? Icons.check_circle_rounded : Icons.description_outlined,
              size: 14,
              color: f.completed
                  ? RlsendColors.success
                  : RlsendColors.mutedFg(brightness),
            ),
            const SizedBox(width: 6),
            Expanded(
              child: Text(
                subPath,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: RlsendColors.fg(brightness),
                      fontWeight: FontWeight.w500,
                    ),
                overflow: TextOverflow.ellipsis,
              ),
            ),
            const SizedBox(width: 8),
            Text(
              '${formatBytes(done)} / ${formatBytes(total)} · ${formatEta(etaSecs, paused: paused, completed: f.completed)}',
              style: Theme.of(context).textTheme.bodySmall?.copyWith(
                    fontSize: 11,
                    fontFeatures: _tabular,
                  ),
            ),
          ],
        ),
        const SizedBox(height: 5),
        _FlatProgressBar(
          value: frac,
          color: accent,
          height: 4,
        ),
      ],
    );
  }
}

class _FlatProgressBar extends StatelessWidget {
  const _FlatProgressBar({
    required this.value,
    required this.color,
    required this.height,
  });

  final double value;
  final Color color;
  final double height;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final track = brightness == Brightness.dark
        ? const Color(0xFF1F2937)
        : const Color(0xFFE2E8F0);
    return ClipRRect(
      borderRadius: BorderRadius.circular(height),
      child: TweenAnimationBuilder<double>(
        tween: Tween<double>(begin: 0, end: value.clamp(0.0, 1.0)),
        duration: const Duration(milliseconds: 180),
        curve: Curves.easeOutCubic,
        builder: (context, animatedValue, _) {
          return LinearProgressIndicator(
            value: animatedValue,
            minHeight: height,
            backgroundColor: track,
            valueColor: AlwaysStoppedAnimation<Color>(color),
          );
        },
      ),
    );
  }
}

class _MetricPill extends StatelessWidget {
  const _MetricPill({
    this.icon,
    required this.label,
    required this.color,
    this.bold = false,
  });

  final IconData? icon;
  final String label;
  final Color color;
  final bool bold;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
      decoration: BoxDecoration(
        color: RlsendColors.softTint(color, brightness),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (icon != null) ...[
            Icon(icon, size: 14, color: color),
            const SizedBox(width: 5),
          ],
          Text(
            label,
            style: TextStyle(
              fontSize: 12,
              fontWeight: bold ? FontWeight.w700 : FontWeight.w600,
              color: color,
              fontFeatures: _tabular,
            ),
          ),
        ],
      ),
    );
  }
}
