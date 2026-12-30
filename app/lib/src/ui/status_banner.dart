import 'package:flutter/material.dart';

import 'theme.dart';
import 'transfer_progress_panel.dart';

enum NotificationTone { info, active, success, warning, error }

final _rawBytesPattern = RegExp(r'\((\d+)\s*B\)');

/// Replaces raw byte counts such as `(8780867076 B)` with readable sizes `(8.18 GiB)`.
String humanizeStatusMessage(String text) {
  return text.replaceAllMapped(_rawBytesPattern, (match) {
    final value = int.tryParse(match.group(1) ?? '');
    if (value == null) return match.group(0) ?? '';
    return '(${formatBytes(value)})';
  });
}

NotificationTone toneForStatus(
  String text, {
  bool isError = false,
  bool isActive = false,
}) {
  if (isError) return NotificationTone.error;
  final lower = text.toLowerCase();
  if (lower.startsWith('send failed') ||
      lower.startsWith('receive failed') ||
      lower.startsWith('failed') ||
      lower.contains('error')) {
    return NotificationTone.error;
  }
  if (isActive || lower.startsWith('sending ')) {
    return NotificationTone.active;
  }
  if (lower.contains('cancel')) {
    return NotificationTone.warning;
  }
  if (lower.startsWith('sent ') ||
      lower.startsWith('received ') ||
      lower.startsWith('settings ') ||
      lower.startsWith('copied') ||
      lower.startsWith('text sent')) {
    return NotificationTone.success;
  }
  return NotificationTone.info;
}

/// High-visibility, dismissible notification banner with semantic accent stripe,
/// smooth fade-out, and optional persistent mode while sending.
class StatusToastBanner extends StatelessWidget {
  const StatusToastBanner({
    super.key,
    required this.message,
    required this.tone,
    required this.visible,
    required this.onClose,
    this.persistent = false,
  });

  final String message;
  final NotificationTone tone;
  final bool visible;
  final VoidCallback onClose;
  final bool persistent;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final isDark = brightness == Brightness.dark;
    final color = switch (tone) {
      NotificationTone.success => RlsendColors.successColor(brightness),
      NotificationTone.active => RlsendColors.accent(brightness),
      NotificationTone.warning => RlsendColors.warningColor(brightness),
      NotificationTone.error => RlsendColors.dangerColor(brightness),
      NotificationTone.info => RlsendColors.accent(brightness),
    };
    final icon = switch (tone) {
      NotificationTone.success => Icons.check_circle_outline_rounded,
      NotificationTone.active => Icons.north_east_rounded,
      NotificationTone.warning => Icons.info_outline_rounded,
      NotificationTone.error => Icons.error_outline_rounded,
      NotificationTone.info => Icons.info_outline_rounded,
    };

    final surface = Color.alphaBlend(
      color.withValues(alpha: isDark ? 0.14 : 0.10),
      RlsendColors.surface(brightness),
    );
    final borderColor = color.withValues(alpha: isDark ? 0.55 : 0.45);
    final fg = RlsendColors.fg(brightness);

    return AnimatedSize(
      duration: const Duration(milliseconds: 220),
      curve: Curves.easeOutCubic,
      alignment: Alignment.topCenter,
      child: AnimatedOpacity(
        opacity: visible ? 1.0 : 0.0,
        duration: const Duration(milliseconds: 280),
        curve: Curves.easeOut,
        child: visible
            ? Padding(
                padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
                child: Align(
                  alignment: Alignment.topCenter,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 860),
                    child: ClipRRect(
                      borderRadius: BorderRadius.circular(11),
                      child: Container(
                        decoration: BoxDecoration(
                          color: surface,
                          borderRadius: BorderRadius.circular(11),
                          border: Border.all(color: borderColor, width: 1.2),
                        ),
                        child: IntrinsicHeight(
                          child: Row(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              Container(width: 4, color: color),
                              Expanded(
                                child: Padding(
                                  padding: const EdgeInsets.fromLTRB(
                                    12,
                                    9,
                                    6,
                                    9,
                                  ),
                                  child: Row(
                                    children: [
                                      Container(
                                        width: 28,
                                        height: 28,
                                        decoration: BoxDecoration(
                                          color: color.withValues(
                                            alpha: isDark ? 0.22 : 0.16,
                                          ),
                                          borderRadius:
                                              BorderRadius.circular(8),
                                        ),
                                        child: tone == NotificationTone.active
                                            ? Padding(
                                                padding:
                                                    const EdgeInsets.all(6.5),
                                                child:
                                                    CircularProgressIndicator(
                                                  strokeWidth: 2,
                                                  color: color,
                                                ),
                                              )
                                            : Icon(
                                                icon,
                                                size: 16,
                                                color: color,
                                              ),
                                      ),
                                      const SizedBox(width: 11),
                                      Expanded(
                                        child: Text(
                                          message,
                                          style: TextStyle(
                                            fontSize: 13,
                                            fontWeight: FontWeight.w600,
                                            height: 1.35,
                                            color: fg,
                                          ),
                                        ),
                                      ),
                                      if (persistent) ...[
                                        const SizedBox(width: 8),
                                        Container(
                                          padding: const EdgeInsets.symmetric(
                                            horizontal: 7,
                                            vertical: 2,
                                          ),
                                          decoration: BoxDecoration(
                                            color: color.withValues(
                                              alpha: isDark ? 0.2 : 0.14,
                                            ),
                                            borderRadius:
                                                BorderRadius.circular(999),
                                          ),
                                          child: Text(
                                            'Sending',
                                            style: TextStyle(
                                              fontSize: 10.5,
                                              fontWeight: FontWeight.w700,
                                              color: color,
                                            ),
                                          ),
                                        ),
                                      ],
                                      const SizedBox(width: 2),
                                      IconButton(
                                        tooltip: 'Dismiss',
                                        style: IconButton.styleFrom(
                                          minimumSize: const Size(32, 32),
                                          tapTargetSize:
                                              MaterialTapTargetSize.shrinkWrap,
                                        ),
                                        icon: Icon(
                                          Icons.close_rounded,
                                          size: 17,
                                          color: fg.withValues(alpha: 0.78),
                                        ),
                                        onPressed: onClose,
                                      ),
                                    ],
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              )
            : const SizedBox(width: double.infinity, height: 0),
      ),
    );
  }
}
