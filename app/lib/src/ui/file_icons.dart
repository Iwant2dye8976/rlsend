import 'package:flutter/material.dart';

/// Visual metadata (icon + accent color) for a file or folder entry.
class FileVisual {
  const FileVisual({
    required this.icon,
    required this.color,
    required this.kindLabel,
  });

  final IconData icon;
  final Color color;
  final String kindLabel;
}

const _audioExts = {
  'mp3', 'm4a', 'wav', 'flac', 'aac', 'ogg', 'opus', 'wma', 'aiff', 'alac',
};
const _videoExts = {
  'mp4', 'mkv', 'mov', 'avi', 'webm', 'flv', 'm4v', 'wmv', 'ts',
};
const _imageExts = {
  'jpg', 'jpeg', 'png', 'webp', 'gif', 'svg', 'bmp', 'heic', 'avif', 'ico',
  'tif', 'tiff',
};
const _appExts = {
  'exe', 'msi', 'dmg', 'apk', 'ipa', 'deb', 'rpm', 'appimage', 'bat', 'cmd',
  'sh', 'ps1', 'pkg',
};
const _archiveExts = {
  'zip', '7z', 'rar', 'tar', 'gz', 'bz2', 'xz', 'zst', 'tgz', 'txz', 'iso',
  'cab',
};
const _docExts = {
  'doc', 'docx', 'txt', 'md', 'rtf', 'odt', 'csv', 'xls', 'xlsx', 'ppt',
  'pptx', 'epub',
};
const _codeExts = {
  'rs', 'dart', 'py', 'js', 'ts', 'tsx', 'jsx', 'json', 'yaml', 'yml', 'toml',
  'xml', 'html', 'css', 'c', 'h', 'cpp', 'hpp', 'go', 'java', 'kt', 'swift',
  'sql', 'ini', 'env', 'lock',
};

String _extensionOf(String name) {
  final normalized = name.replaceAll('\\', '/');
  final slash = normalized.lastIndexOf('/');
  final base = slash >= 0 ? normalized.substring(slash + 1) : normalized;
  final dot = base.lastIndexOf('.');
  if (dot <= 0 || dot == base.length - 1) return '';
  return base.substring(dot + 1).toLowerCase();
}

/// Returns a distinct icon and restrained color matched to the file extension or folder state.
FileVisual visualForItem(
  String name, {
  required bool isFolder,
  required Brightness brightness,
  bool expanded = false,
}) {
  final isDark = brightness == Brightness.dark;
  if (isFolder) {
    return FileVisual(
      icon: expanded ? Icons.folder_open_rounded : Icons.folder_rounded,
      color: isDark ? const Color(0xFF2DD4BF) : const Color(0xFF0D9488),
      kindLabel: 'Folder',
    );
  }

  final ext = _extensionOf(name);
  if (_audioExts.contains(ext)) {
    return FileVisual(
      icon: Icons.graphic_eq_rounded,
      color: isDark ? const Color(0xFFFB7185) : const Color(0xFFE11D48),
      kindLabel: 'Audio',
    );
  }
  if (_videoExts.contains(ext)) {
    return FileVisual(
      icon: Icons.movie_outlined,
      color: isDark ? const Color(0xFF38BDF8) : const Color(0xFF0284C7),
      kindLabel: 'Video',
    );
  }
  if (_imageExts.contains(ext)) {
    return FileVisual(
      icon: Icons.image_outlined,
      color: isDark ? const Color(0xFF4ADE80) : const Color(0xFF16A34A),
      kindLabel: 'Image',
    );
  }
  if (_appExts.contains(ext)) {
    return FileVisual(
      icon: Icons.terminal_rounded,
      color: isDark ? const Color(0xFFFBBF24) : const Color(0xFFB45309),
      kindLabel: 'App',
    );
  }
  if (_archiveExts.contains(ext)) {
    return FileVisual(
      icon: Icons.inventory_2_outlined,
      color: isDark ? const Color(0xFFFB923C) : const Color(0xFFEA580C),
      kindLabel: 'Archive',
    );
  }
  if (ext == 'pdf') {
    return FileVisual(
      icon: Icons.picture_as_pdf_outlined,
      color: isDark ? const Color(0xFFF87171) : const Color(0xFFDC2626),
      kindLabel: 'PDF',
    );
  }
  if (_docExts.contains(ext)) {
    return FileVisual(
      icon: Icons.article_outlined,
      color: isDark ? const Color(0xFF60A5FA) : const Color(0xFF2563EB),
      kindLabel: 'Doc',
    );
  }
  if (_codeExts.contains(ext)) {
    return FileVisual(
      icon: Icons.code_rounded,
      color: isDark ? const Color(0xFF22D3EE) : const Color(0xFF0891B2),
      kindLabel: 'Code',
    );
  }

  return FileVisual(
    icon: Icons.description_outlined,
    color: isDark ? const Color(0xFF9CA3AF) : const Color(0xFF64748B),
    kindLabel: ext.isEmpty ? 'File' : ext.toUpperCase(),
  );
}
