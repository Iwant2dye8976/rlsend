import 'package:flutter/material.dart';
import 'package:qr_flutter/qr_flutter.dart';

import 'theme.dart';

const _mono = 'monospace';
const _tabular = [FontFeature.tabularFigures()];

/// Redesigned pairing card with a balanced horizontal split on desktop
/// and clean stacked layout on narrow screens.
class PairDeviceCard extends StatefulWidget {
  const PairDeviceCard({
    super.key,
    required this.pairingUri,
    required this.lanIps,
    required this.port,
    required this.fingerprint,
    required this.onCopyUri,
    required this.onCopyAddress,
    required this.onCopyFingerprint,
  });

  final String pairingUri;
  final List<String> lanIps;
  final int port;
  final String fingerprint;
  final VoidCallback onCopyUri;
  final void Function(String address) onCopyAddress;
  final VoidCallback onCopyFingerprint;

  @override
  State<PairDeviceCard> createState() => _PairDeviceCardState();
}

class _PairDeviceCardState extends State<PairDeviceCard> {
  bool _showAllIps = false;

  /// Prefer IPv4 addresses (and RFC1918 LAN addresses first) so the primary
  /// address is immediately visible instead of buried behind IPv6 entries.
  List<String> _sortedIps() {
    int rank(String ip) {
      if (ip.startsWith('192.168.')) return 0;
      if (ip.startsWith('10.')) return 1;
      if (ip.startsWith('172.')) return 2;
      if (!ip.contains(':')) return 3;
      if (ip.startsWith('fe80') || ip.startsWith('fd') || ip.startsWith('fc')) {
        return 4;
      }
      return 5;
    }

    final copy = List<String>.from(widget.lanIps);
    copy.sort((a, b) => rank(a).compareTo(rank(b)));
    return copy;
  }

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final accent = RlsendColors.accent(brightness);
    final muted = RlsendColors.muted(brightness);
    final border = RlsendColors.border(brightness);
    final fg = RlsendColors.fg(brightness);
    final mutedFg = RlsendColors.mutedFg(brightness);

    final sortedIps = _sortedIps();
    const collapsedLimit = 3;
    final hasOverflow = sortedIps.length > collapsedLimit;
    final visibleIps = (_showAllIps || !hasOverflow)
        ? sortedIps
        : sortedIps.take(collapsedLimit).toList();
    final hiddenCount = sortedIps.length - visibleIps.length;
    final shortFp = widget.fingerprint.length > 16
        ? '${widget.fingerprint.substring(0, 16)}…'
        : widget.fingerprint;

    final qrBlock = Container(
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: Colors.white,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: RlsendColors.lightBorder),
      ),
      child: QrImageView(
        data: widget.pairingUri,
        size: 162,
        padding: const EdgeInsets.all(2),
      ),
    );

    final infoBlock = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        // Title row + port pill
        Row(
          children: [
            Flexible(
              child: Text(
                'Pair this device',
                style: Theme.of(context).textTheme.titleMedium,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            const SizedBox(width: 8),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
              decoration: BoxDecoration(
                color: RlsendColors.softTint(accent, brightness),
                borderRadius: BorderRadius.circular(6),
              ),
              child: Text(
                ':${widget.port}',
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
        const SizedBox(height: 3),
        Text(
          'Scan with another rlsend device or copy the pairing URI.',
          style: Theme.of(context).textTheme.bodySmall,
        ),
        const SizedBox(height: 14),

        // Unified pairing URI strip with integrated copy button
        Container(
          decoration: BoxDecoration(
            color: muted,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(color: border),
          ),
          padding: const EdgeInsets.fromLTRB(12, 6, 6, 6),
          child: Row(
            children: [
              Expanded(
                child: SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: SelectableText(
                    widget.pairingUri,
                    maxLines: 1,
                    style: TextStyle(
                      fontFamily: _mono,
                      fontSize: 12,
                      color: fg,
                    ),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              FilledButton.tonalIcon(
                onPressed: widget.onCopyUri,
                style: FilledButton.styleFrom(
                  minimumSize: const Size(0, 32),
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 6,
                  ),
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(7),
                  ),
                  backgroundColor: RlsendColors.softTint(accent, brightness),
                  foregroundColor: accent,
                  textStyle: const TextStyle(
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                icon: const Icon(Icons.copy_rounded, size: 14),
                label: const Text('Copy'),
              ),
            ],
          ),
        ),
        const SizedBox(height: 14),

        // Structured metadata rows
        _MetaRow(
          label: 'LAN',
          child: sortedIps.isEmpty
              ? Text(
                  'No addresses detected',
                  style: Theme.of(context).textTheme.bodySmall,
                )
              : Wrap(
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    for (final ip in visibleIps)
                      _AddressChip(
                        label: ip,
                        onTap: () => widget.onCopyAddress('$ip:${widget.port}'),
                      ),
                    if (hasOverflow)
                      InkWell(
                        borderRadius: BorderRadius.circular(6),
                        onTap: () => setState(() => _showAllIps = !_showAllIps),
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 8,
                            vertical: 4,
                          ),
                          decoration: BoxDecoration(
                            color: RlsendColors.softTint(accent, brightness),
                            borderRadius: BorderRadius.circular(6),
                          ),
                          child: Text(
                            _showAllIps ? 'Show less' : '+$hiddenCount more',
                            style: TextStyle(
                              fontSize: 11.5,
                              fontWeight: FontWeight.w600,
                              color: accent,
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
        ),
        const SizedBox(height: 10),
        _MetaRow(
          label: 'SHA-256',
          child: InkWell(
            borderRadius: BorderRadius.circular(6),
            onTap: widget.onCopyFingerprint,
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 2),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Flexible(
                    child: Text(
                      shortFp,
                      style: TextStyle(
                        fontFamily: _mono,
                        fontSize: 12,
                        color: fg,
                        fontFeatures: _tabular,
                      ),
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  const SizedBox(width: 6),
                  Icon(Icons.copy_rounded, size: 13.5, color: mutedFg),
                ],
              ),
            ),
          ),
        ),
      ],
    );

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(20),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final sideBySide = constraints.maxWidth >= 520;
            if (sideBySide) {
              return Row(
                crossAxisAlignment: CrossAxisAlignment.center,
                children: [
                  qrBlock,
                  const SizedBox(width: 22),
                  Expanded(child: infoBlock),
                ],
              );
            }
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Center(child: qrBlock),
                const SizedBox(height: 18),
                infoBlock,
              ],
            );
          },
        ),
      ),
    );
  }
}

class _MetaRow extends StatelessWidget {
  const _MetaRow({required this.label, required this.child});

  final String label;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 64,
          child: Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text(
              label,
              style: Theme.of(context).textTheme.bodySmall?.copyWith(
                    fontSize: 11.5,
                    fontWeight: FontWeight.w600,
                    color: RlsendColors.mutedFg(brightness),
                  ),
            ),
          ),
        ),
        Expanded(child: child),
      ],
    );
  }
}

class _AddressChip extends StatelessWidget {
  const _AddressChip({required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    return Tooltip(
      message: 'Copy address',
      child: InkWell(
        borderRadius: BorderRadius.circular(6),
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
          decoration: BoxDecoration(
            color: RlsendColors.muted(brightness),
            borderRadius: BorderRadius.circular(6),
            border: Border.all(color: RlsendColors.border(brightness)),
          ),
          child: Text(
            label,
            style: TextStyle(
              fontFamily: _mono,
              fontSize: 11.5,
              color: RlsendColors.fg(brightness),
              fontFeatures: _tabular,
            ),
          ),
        ),
      ),
    );
  }
}
