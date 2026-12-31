import 'package:flutter/material.dart';

import 'theme.dart';

class SettingsTab extends StatelessWidget {
  const SettingsTab({
    super.key,
    required this.streams,
    required this.compress,
    this.stripExif = false,
    required this.maxKbpsCtrl,
    required this.onStreamsChanged,
    required this.onCompressChanged,
    this.onStripExifChanged,
    required this.onSaveSettings,
  });

  final int streams;
  final bool compress;
  final bool stripExif;
  final TextEditingController maxKbpsCtrl;
  final ValueChanged<int> onStreamsChanged;
  final ValueChanged<bool> onCompressChanged;
  final ValueChanged<bool>? onStripExifChanged;
  final VoidCallback onSaveSettings;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final accent = RlsendColors.accent(brightness);
    return wrapTabContent([
      const SectionHeader('Transfer Engine'),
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
                      '$streams',
                      style: TextStyle(
                        fontWeight: FontWeight.w700,
                        color: accent,
                      ),
                    ),
                  ),
                ],
              ),
              Slider(
                value: streams.toDouble(),
                min: 1,
                max: 16,
                divisions: 15,
                label: '$streams',
                onChanged: (v) => onStreamsChanged(v.round()),
              ),
              const Divider(),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('Fast zstd compression'),
                subtitle:
                    const Text('Auto-skips already-compressed files & media'),
                value: compress,
                onChanged: onCompressChanged,
              ),
              if (onStripExifChanged != null)
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('Remove EXIF & metadata'),
                  subtitle: const Text(
                    'Strips GPS & camera metadata from JPEG, PNG, WebP, MP4, MOV before sending',
                  ),
                  value: stripExif,
                  onChanged: onStripExifChanged,
                ),
              const SizedBox(height: 12),
              TextField(
                controller: maxKbpsCtrl,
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
          onPressed: onSaveSettings,
          icon: const Icon(Icons.check_rounded, size: 18),
          label: const Text('Save settings'),
        ),
      ),
    ]);
  }
}
