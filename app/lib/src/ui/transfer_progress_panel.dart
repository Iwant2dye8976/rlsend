import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../rust/api.dart' as api;
import 'file_icons.dart';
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

  String get key => isFolder ? 'dir:$name' : 'file:$name';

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

/// Sticky top progress strip that stays pinned above all tabs (Send, Receive, Settings).
class StickyProgressBar extends StatelessWidget {
  const StickyProgressBar({
    super.key,
    required this.progress,
    required this.onTap,
    required this.onTogglePause,
    required this.onCancel,
  });

  final api.ProgressView progress;
  final VoidCallback onTap;
  final VoidCallback onTogglePause;
  final VoidCallback onCancel;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final isSend = progress.direction == 'send';
    final total = progress.totalBytes.toDouble();
    final done = progress.doneBytes.toDouble();
    final frac = total > 0 ? (done / total).clamp(0.0, 1.0) : 0.0;
    final pct = (frac * 100).round();
    final speed = progress.bytesPerSec.toDouble();
    final isComplete =
        progress.totalFiles > 0 && progress.doneFiles >= progress.totalFiles;

    final accent = isComplete
        ? RlsendColors.successColor(brightness)
        : progress.paused
            ? RlsendColors.warningColor(brightness)
            : RlsendColors.accent(brightness);
    final danger = RlsendColors.dangerColor(brightness);
    final etaText = formatEta(
      progress.etaSecs?.toInt(),
      paused: progress.paused,
      completed: isComplete,
    );

    return Material(
      color: RlsendColors.surface(brightness),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          InkWell(
            onTap: onTap,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(16, 10, 12, 10),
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
                      isComplete
                          ? Icons.check_rounded
                          : progress.paused
                              ? Icons.pause_rounded
                              : isSend
                                  ? Icons.north_east_rounded
                                  : Icons.south_west_rounded,
                      size: 16,
                      color: accent,
                    ),
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Row(
                          children: [
                            Flexible(
                              child: Text(
                                isComplete
                                    ? (isSend ? 'Sent' : 'Received')
                                    : (isSend
                                        ? 'Sending to ${progress.peerName}'
                                        : 'Receiving from ${progress.peerName}'),
                                style: Theme.of(context)
                                    .textTheme
                                    .bodyMedium
                                    ?.copyWith(fontWeight: FontWeight.w600),
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                            const SizedBox(width: 8),
                            Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 7,
                                vertical: 1.5,
                              ),
                              decoration: BoxDecoration(
                                color: RlsendColors.softTint(accent, brightness),
                                borderRadius: BorderRadius.circular(999),
                              ),
                              child: Text(
                                '$pct%',
                                style: TextStyle(
                                  fontSize: 11.5,
                                  fontWeight: FontWeight.w700,
                                  color: accent,
                                  fontFeatures: _tabular,
                                ),
                              ),
                            ),
                          ],
                        ),
                        const SizedBox(height: 1),
                        Text(
                          '${progress.doneFiles}/${progress.totalFiles} files · '
                          '${formatBytes(done)} / ${formatBytes(total)} · '
                          '${formatBytes(speed)}/s · $etaText',
                          style:
                              Theme.of(context).textTheme.bodySmall?.copyWith(
                                    fontSize: 11.5,
                                    fontFeatures: _tabular,
                                  ),
                          overflow: TextOverflow.ellipsis,
                        ),
                      ],
                    ),
                  ),
                  if (isSend) ...[
                    const SizedBox(width: 6),
                    IconButton(
                      tooltip: progress.paused ? 'Resume transfer' : 'Pause transfer',
                      style: IconButton.styleFrom(
                        minimumSize: const Size(34, 34),
                        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      ),
                      icon: Icon(
                        progress.paused
                            ? Icons.play_arrow_rounded
                            : Icons.pause_rounded,
                        size: 18,
                      ),
                      color: RlsendColors.fg(brightness),
                      onPressed: onTogglePause,
                    ),
                    IconButton(
                      tooltip: 'Cancel all',
                      style: IconButton.styleFrom(
                        minimumSize: const Size(34, 34),
                        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      ),
                      icon: const Icon(Icons.stop_circle_outlined, size: 18),
                      color: danger,
                      onPressed: onCancel,
                    ),
                  ] else ...[
                    const SizedBox(width: 4),
                    Icon(
                      Icons.chevron_right_rounded,
                      size: 18,
                      color: RlsendColors.mutedFg(brightness),
                    ),
                  ],
                ],
              ),
            ),
          ),
          FlatProgressBar(
            value: frac,
            color: accent,
            height: 3,
            radius: 0,
          ),
          Divider(height: 1, color: RlsendColors.border(brightness)),
        ],
      ),
    );
  }
}

/// Reusable inline row for a standalone file or folder during transfer,
/// supporting expandable nested files and per-item cancellation.
class TransferGroupRow extends StatefulWidget {
  const TransferGroupRow({
    super.key,
    required this.item,
    required this.bytesPerSec,
    required this.paused,
    this.subtitle,
    this.cancelled = false,
    this.onCancel,
    this.initiallyExpanded = false,
  });

  final TransferGroupItem item;
  final double bytesPerSec;
  final bool paused;
  final String? subtitle;
  final bool cancelled;
  final VoidCallback? onCancel;
  final bool initiallyExpanded;

  @override
  State<TransferGroupRow> createState() => _TransferGroupRowState();
}

class _TransferGroupRowState extends State<TransferGroupRow> {
  late bool _expanded = widget.initiallyExpanded;

  @override
  Widget build(BuildContext context) {
    final item = widget.item;
    final brightness = Theme.of(context).brightness;
    final danger = RlsendColors.dangerColor(brightness);
    final success = RlsendColors.successColor(brightness);
    final warning = RlsendColors.warningColor(brightness);
    final accentPrimary = RlsendColors.accent(brightness);
    final visual = visualForItem(
      item.name,
      isFolder: item.isFolder,
      brightness: brightness,
      expanded: _expanded,
    );

    final statusColor = widget.cancelled
        ? danger
        : item.completed
            ? success
            : widget.paused
                ? warning
                : visual.color;

    final barColor = widget.cancelled
        ? danger.withValues(alpha: 0.45)
        : item.completed
            ? success
            : widget.paused
                ? warning
                : accentPrimary;

    final etaSecs = estimateItemEta(
      remainingBytes: math.max(0, item.totalBytes - item.doneBytes),
      bytesPerSec: widget.bytesPerSec,
      paused: widget.paused,
      completed: item.completed,
    );
    final pct = (item.fraction * 100).round();
    final canCancel =
        widget.onCancel != null && !item.completed && !widget.cancelled;

    final statusText = widget.cancelled
        ? 'Cancelled'
        : formatEta(
            etaSecs,
            paused: widget.paused,
            completed: item.completed,
          );

    return Container(
      decoration: BoxDecoration(
        color: RlsendColors.muted(brightness),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(
          color: widget.cancelled
              ? danger.withValues(alpha: 0.3)
              : RlsendColors.border(brightness),
        ),
      ),
      child: Column(
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(10),
            onTap: item.isFolder
                ? () => setState(() => _expanded = !_expanded)
                : null,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(12, 10, 8, 10),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Container(
                        width: 32,
                        height: 32,
                        decoration: BoxDecoration(
                          color: RlsendColors.softTint(statusColor, brightness),
                          borderRadius: BorderRadius.circular(8),
                        ),
                        child: Icon(
                          widget.cancelled
                              ? Icons.block_rounded
                              : item.completed
                                  ? Icons.check_rounded
                                  : visual.icon,
                          color: statusColor,
                          size: 17,
                        ),
                      ),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              item.name,
                              style: Theme.of(context)
                                  .textTheme
                                  .bodyMedium
                                  ?.copyWith(
                                    fontWeight: FontWeight.w600,
                                    color: widget.cancelled
                                        ? RlsendColors.mutedFg(brightness)
                                        : RlsendColors.fg(brightness),
                                    decoration: widget.cancelled
                                        ? TextDecoration.lineThrough
                                        : null,
                                  ),
                              overflow: TextOverflow.ellipsis,
                            ),
                            Text(
                              item.isFolder
                                  ? '${item.doneFiles}/${item.totalFiles} files · ${formatBytes(item.doneBytes)} / ${formatBytes(item.totalBytes)}'
                                  : '${formatBytes(item.doneBytes)} / ${formatBytes(item.totalBytes)}',
                              style: Theme.of(context)
                                  .textTheme
                                  .bodySmall
                                  ?.copyWith(
                                    fontSize: 11.5,
                                    fontFeatures: _tabular,
                                  ),
                              overflow: TextOverflow.ellipsis,
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 8),
                      Column(
                        crossAxisAlignment: CrossAxisAlignment.end,
                        children: [
                          Text(
                            widget.cancelled ? 'Stopped' : '$pct%',
                            style: TextStyle(
                              fontSize: 12,
                              fontWeight: FontWeight.w700,
                              color: widget.cancelled
                                  ? danger
                                  : item.completed
                                      ? success
                                      : widget.paused
                                          ? warning
                                          : accentPrimary,
                              fontFeatures: _tabular,
                            ),
                          ),
                          Text(
                            statusText,
                            style: Theme.of(context)
                                .textTheme
                                .bodySmall
                                ?.copyWith(
                                  fontSize: 11,
                                  fontFeatures: _tabular,
                                ),
                          ),
                        ],
                      ),
                      if (canCancel) ...[
                        const SizedBox(width: 2),
                        IconButton(
                          tooltip: item.isFolder ? 'Cancel folder' : 'Cancel file',
                          style: IconButton.styleFrom(
                            minimumSize: const Size(32, 32),
                            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                          ),
                          icon: Icon(Icons.close_rounded, size: 17, color: danger),
                          onPressed: widget.onCancel,
                        ),
                      ],
                      if (item.isFolder) ...[
                        const SizedBox(width: 2),
                        Icon(
                          _expanded
                              ? Icons.expand_less_rounded
                              : Icons.expand_more_rounded,
                          size: 19,
                          color: RlsendColors.mutedFg(brightness),
                        ),
                      ],
                    ],
                  ),
                  const SizedBox(height: 8),
                  FlatProgressBar(
                    value: item.fraction,
                    color: barColor,
                    height: 5,
                  ),
                ],
              ),
            ),
          ),
          if (item.isFolder && _expanded) ...[
            Divider(color: RlsendColors.border(brightness)),
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 8, 12, 10),
              child: Column(
                children: [
                  for (int j = 0; j < item.files.length; j++) ...[
                    if (j > 0) const SizedBox(height: 8),
                    _buildNestedFileRow(
                      context,
                      item.files[j],
                      bytesPerSec: widget.bytesPerSec,
                      paused: widget.paused,
                      cancelled: widget.cancelled,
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
    BuildContext context,
    api.FileProgressView f, {
    required double bytesPerSec,
    required bool paused,
    required bool cancelled,
    required Brightness brightness,
  }) {
    final normalized = f.relPath.replaceAll('\\', '/');
    final slashIdx = normalized.indexOf('/');
    final subPath =
        slashIdx >= 0 ? normalized.substring(slashIdx + 1) : normalized;
    final done = f.doneBytes.toDouble();
    final total = f.totalBytes.toDouble();
    final frac =
        total > 0 ? (done / total).clamp(0.0, 1.0) : (f.completed ? 1.0 : 0.0);
    final visual = visualForItem(
      subPath,
      isFolder: false,
      brightness: brightness,
    );
    final accent = cancelled
        ? RlsendColors.dangerColor(brightness).withValues(alpha: 0.45)
        : f.completed
            ? RlsendColors.successColor(brightness)
            : paused
                ? RlsendColors.warningColor(brightness)
                : visual.color;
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
              cancelled
                  ? Icons.block_rounded
                  : f.completed
                      ? Icons.check_circle_rounded
                      : visual.icon,
              size: 14,
              color: f.completed
                  ? RlsendColors.successColor(brightness)
                  : accent,
            ),
            const SizedBox(width: 6),
            Expanded(
              child: Text(
                subPath,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: cancelled
                          ? RlsendColors.mutedFg(brightness)
                          : RlsendColors.fg(brightness),
                      fontWeight: FontWeight.w500,
                      decoration: cancelled ? TextDecoration.lineThrough : null,
                    ),
                overflow: TextOverflow.ellipsis,
              ),
            ),
            const SizedBox(width: 8),
            Text(
              cancelled
                  ? 'Stopped'
                  : '${formatBytes(done)} / ${formatBytes(total)} · ${formatEta(etaSecs, paused: paused, completed: f.completed)}',
              style: Theme.of(context).textTheme.bodySmall?.copyWith(
                    fontSize: 11,
                    fontFeatures: _tabular,
                  ),
            ),
          ],
        ),
        const SizedBox(height: 5),
        FlatProgressBar(
          value: frac,
          color: accent,
          height: 3.5,
        ),
      ],
    );
  }
}

class TransferProgressPanel extends StatelessWidget {
  const TransferProgressPanel({
    super.key,
    required this.progress,
    required this.onTogglePause,
    required this.onCancel,
    this.cancelledKeys = const {},
    this.onCancelItem,
    this.showHeader = true,
  });

  final api.ProgressView progress;
  final VoidCallback onTogglePause;
  final VoidCallback onCancel;
  final Set<String> cancelledKeys;
  final void Function(TransferGroupItem item)? onCancelItem;
  final bool showHeader;

  @override
  Widget build(BuildContext context) {
    final p = progress;
    final brightness = Theme.of(context).brightness;
    final isSend = p.direction == 'send';
    final total = p.totalBytes.toDouble();
    final done = p.doneBytes.toDouble();
    final frac = total > 0 ? (done / total).clamp(0.0, 1.0) : 0.0;
    final pct = (frac * 100).round();
    final speed = p.bytesPerSec.toDouble();
    final isComplete = p.totalFiles > 0 && p.doneFiles >= p.totalFiles;

    final accent = isComplete
        ? RlsendColors.successColor(brightness)
        : p.paused
            ? RlsendColors.warningColor(brightness)
            : RlsendColors.accent(brightness);
    final danger = RlsendColors.dangerColor(brightness);

    final etaText = formatEta(
      p.etaSecs?.toInt(),
      paused: p.paused,
      completed: isComplete,
    );

    final groups = groupTransferFiles(p.files);
    final borderColor =
        accent.withValues(alpha: brightness == Brightness.dark ? 0.42 : 0.32);

    return Card(
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(color: borderColor, width: 1.25),
      ),
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (showHeader) ...[
              Row(
                children: [
                  Container(
                    width: 36,
                    height: 36,
                    decoration: BoxDecoration(
                      color: RlsendColors.softTint(accent, brightness),
                      borderRadius: BorderRadius.circular(10),
                    ),
                    child: Icon(
                      isComplete
                          ? Icons.check_circle_outline_rounded
                          : p.paused
                              ? Icons.pause_circle_outline_rounded
                              : isSend
                                  ? Icons.north_east_rounded
                                  : Icons.south_west_rounded,
                      color: accent,
                      size: 19,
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
                          style:
                              Theme.of(context).textTheme.bodySmall?.copyWith(
                                    fontFeatures: _tabular,
                                  ),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 8),
                  _MetricPill(label: '$pct%', color: accent, bold: true),
                ],
              ),
              const SizedBox(height: 12),
              FlatProgressBar(value: frac, color: accent, height: 8),
              const SizedBox(height: 12),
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
                        color: RlsendColors.accent(brightness),
                      ),
                      _MetricPill(
                        icon: isComplete
                            ? Icons.check_rounded
                            : p.paused
                                ? Icons.pause_rounded
                                : Icons.schedule_rounded,
                        label: etaText,
                        color: isComplete
                            ? RlsendColors.successColor(brightness)
                            : p.paused
                                ? RlsendColors.warningColor(brightness)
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
                          onPressed: onTogglePause,
                          style: OutlinedButton.styleFrom(
                            minimumSize: const Size(0, 36),
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 8,
                            ),
                          ),
                          icon: Icon(
                            p.paused
                                ? Icons.play_arrow_rounded
                                : Icons.pause_rounded,
                            size: 17,
                          ),
                          label: Text(p.paused ? 'Resume' : 'Pause'),
                        ),
                        OutlinedButton.icon(
                          onPressed: onCancel,
                          style: OutlinedButton.styleFrom(
                            minimumSize: const Size(0, 36),
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 8,
                            ),
                            foregroundColor: danger,
                            side: BorderSide(
                              color: danger.withValues(alpha: 0.4),
                            ),
                          ),
                          icon: const Icon(Icons.close_rounded, size: 17),
                          label: const Text('Cancel'),
                        ),
                      ],
                    ),
                ],
              ),
            ],
            if (groups.isNotEmpty) ...[
              if (showHeader) ...[
                const SizedBox(height: 14),
                const Divider(),
                const SizedBox(height: 12),
              ],
              Text(
                'Items (${groups.length})',
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      fontWeight: FontWeight.w600,
                    ),
              ),
              const SizedBox(height: 8),
              for (int i = 0; i < groups.length; i++) ...[
                if (i > 0) const SizedBox(height: 8),
                TransferGroupRow(
                  item: groups[i],
                  bytesPerSec: speed,
                  paused: p.paused,
                  cancelled: cancelledKeys.contains(groups[i].key),
                  onCancel: onCancelItem != null
                      ? () => onCancelItem!(groups[i])
                      : null,
                ),
              ],
            ],
          ],
        ),
      ),
    );
  }
}

class FlatProgressBar extends StatelessWidget {
  const FlatProgressBar({
    super.key,
    required this.value,
    required this.color,
    required this.height,
    this.radius,
  });

  final double value;
  final Color color;
  final double height;
  final double? radius;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final track = brightness == Brightness.dark
        ? const Color(0xFF262930)
        : const Color(0xFFE4E2DC);
    final effectiveRadius = radius ?? height;
    return ClipRRect(
      borderRadius: BorderRadius.circular(effectiveRadius),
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
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4.5),
      decoration: BoxDecoration(
        color: RlsendColors.softTint(color, brightness),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (icon != null) ...[
            Icon(icon, size: 13.5, color: color),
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
