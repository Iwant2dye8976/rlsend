import 'package:flutter/material.dart';

/// Warm Graphite & Signal Teal design tokens for rlsend.
/// Neutral stone/carbon surfaces let file-type icons and transfer status carry the color.
abstract final class RlsendColors {
  // Brand & semantic accents
  static const Color primaryLight = Color(0xFF0D9488); // Signal teal (light mode)
  static const Color primaryDark = Color(0xFF14B8A6); // Signal teal (dark mode)
  static const Color primary = Color(0xFF0D9488); // Default accent
  static const Color onPrimaryDark = Color(0xFF042421);
  static const Color secondary = Color(0xFF2DD4BF);
  static const Color amber = Color(0xFFD99B16); // Paused / warning
  static const Color amberDark = Color(0xFFEAB308);
  static const Color success = Color(0xFF16A34A); // Completed / trusted
  static const Color successDark = Color(0xFF22C55E);
  static const Color destructive = Color(0xFFE11D48); // Cancel / reject / remove
  static const Color destructiveDark = Color(0xFFFB7185);

  // Light palette (warm paper)
  static const Color lightBg = Color(0xFFF6F5F2);
  static const Color lightSurface = Color(0xFFFFFFFF);
  static const Color lightMuted = Color(0xFFEFEEEA);
  static const Color lightBorder = Color(0xFFDFDDD7);
  static const Color lightFg = Color(0xFF141517);
  static const Color lightMutedFg = Color(0xFF5E616A);

  // Dark palette (warm graphite)
  static const Color darkBg = Color(0xFF0E0F10);
  static const Color darkSurface = Color(0xFF16171A);
  static const Color darkMuted = Color(0xFF1E2024);
  static const Color darkBorder = Color(0xFF2A2D33);
  static const Color darkFg = Color(0xFFF4F4F5);
  static const Color darkMutedFg = Color(0xFF9A9FA8);

  static Color accent(Brightness b) =>
      b == Brightness.dark ? primaryDark : primaryLight;
  static Color onAccent(Brightness b) =>
      b == Brightness.dark ? onPrimaryDark : Colors.white;
  static Color warningColor(Brightness b) =>
      b == Brightness.dark ? amberDark : amber;
  static Color successColor(Brightness b) =>
      b == Brightness.dark ? successDark : success;
  static Color dangerColor(Brightness b) =>
      b == Brightness.dark ? destructiveDark : destructive;

  static Color border(Brightness b) =>
      b == Brightness.dark ? darkBorder : lightBorder;
  static Color muted(Brightness b) =>
      b == Brightness.dark ? darkMuted : lightMuted;
  static Color mutedFg(Brightness b) =>
      b == Brightness.dark ? darkMutedFg : lightMutedFg;
  static Color surface(Brightness b) =>
      b == Brightness.dark ? darkSurface : lightSurface;
  static Color background(Brightness b) =>
      b == Brightness.dark ? darkBg : lightBg;
  static Color fg(Brightness b) => b == Brightness.dark ? darkFg : lightFg;

  static Color softTint(Color base, Brightness b) =>
      base.withValues(alpha: b == Brightness.dark ? 0.16 : 0.11);
}

ThemeData buildRlsendTheme(Brightness brightness) {
  final isDark = brightness == Brightness.dark;
  final bg = RlsendColors.background(brightness);
  final surface = RlsendColors.surface(brightness);
  final muted = RlsendColors.muted(brightness);
  final border = RlsendColors.border(brightness);
  final fg = RlsendColors.fg(brightness);
  final mutedFg = RlsendColors.mutedFg(brightness);
  final accent = RlsendColors.accent(brightness);
  final onAccent = RlsendColors.onAccent(brightness);
  final warning = RlsendColors.warningColor(brightness);
  final danger = RlsendColors.dangerColor(brightness);

  final scheme = ColorScheme(
    brightness: brightness,
    primary: accent,
    onPrimary: onAccent,
    primaryContainer: RlsendColors.softTint(accent, brightness),
    onPrimaryContainer:
        isDark ? const Color(0xFF5EEAD4) : const Color(0xFF115E59),
    secondary: isDark ? const Color(0xFF38BDF8) : const Color(0xFF0284C7),
    onSecondary: isDark ? const Color(0xFF082F49) : Colors.white,
    secondaryContainer: muted,
    onSecondaryContainer: fg,
    tertiary: warning,
    onTertiary: isDark ? const Color(0xFF1E1904) : Colors.white,
    tertiaryContainer: RlsendColors.softTint(warning, brightness),
    onTertiaryContainer:
        isDark ? const Color(0xFFFDE047) : const Color(0xFF854D0E),
    error: danger,
    onError: isDark ? const Color(0xFF2B0710) : Colors.white,
    errorContainer: RlsendColors.softTint(danger, brightness),
    onErrorContainer:
        isDark ? const Color(0xFFFDA4AF) : const Color(0xFF9F1239),
    surface: surface,
    onSurface: fg,
    onSurfaceVariant: mutedFg,
    outline: border,
    outlineVariant: border,
    shadow: Colors.transparent,
    scrim: Colors.black54,
    inverseSurface: isDark ? RlsendColors.lightSurface : RlsendColors.darkSurface,
    onInverseSurface: isDark ? RlsendColors.lightFg : RlsendColors.darkFg,
    inversePrimary: accent,
  );

  final btnShape = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(10),
  );
  const btnPadding = EdgeInsets.symmetric(horizontal: 16, vertical: 11);
  const minBtnSize = Size(0, 42);
  const btnText = TextStyle(fontSize: 13.5, fontWeight: FontWeight.w600);

  return ThemeData(
    useMaterial3: true,
    brightness: brightness,
    colorScheme: scheme,
    scaffoldBackgroundColor: bg,
    dividerColor: border,
    dividerTheme: DividerThemeData(color: border, thickness: 1, space: 1),
    appBarTheme: AppBarTheme(
      backgroundColor: surface,
      foregroundColor: fg,
      elevation: 0,
      scrolledUnderElevation: 0,
      surfaceTintColor: Colors.transparent,
      centerTitle: false,
      shape: Border(bottom: BorderSide(color: border)),
    ),
    cardTheme: CardThemeData(
      color: surface,
      elevation: 0,
      margin: EdgeInsets.zero,
      surfaceTintColor: Colors.transparent,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(color: border),
      ),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        elevation: 0,
        minimumSize: minBtnSize,
        padding: btnPadding,
        shape: btnShape,
        textStyle: btnText,
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        elevation: 0,
        minimumSize: minBtnSize,
        padding: btnPadding,
        shape: btnShape,
        side: BorderSide(color: border, width: 1.15),
        foregroundColor: fg,
        backgroundColor: Colors.transparent,
        textStyle: btnText,
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        minimumSize: const Size(0, 38),
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        shape: btnShape,
        textStyle: btnText,
      ),
    ),
    iconButtonTheme: IconButtonThemeData(
      style: IconButton.styleFrom(
        minimumSize: const Size(38, 38),
        shape: btnShape,
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: isDark ? RlsendColors.darkBg : RlsendColors.lightBg,
      contentPadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 13),
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(10),
        borderSide: BorderSide(color: border),
      ),
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(10),
        borderSide: BorderSide(color: border),
      ),
      focusedBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(10),
        borderSide: BorderSide(color: accent, width: 1.5),
      ),
    ),
    scrollbarTheme: ScrollbarThemeData(
      thumbVisibility: WidgetStateProperty.all(true),
      thickness: WidgetStateProperty.all(5),
      radius: const Radius.circular(999),
      thumbColor: WidgetStateProperty.all(
        mutedFg.withValues(alpha: isDark ? 0.35 : 0.4),
      ),
    ),
    navigationRailTheme: NavigationRailThemeData(
      backgroundColor: surface,
      indicatorColor: RlsendColors.softTint(accent, brightness),
      selectedIconTheme: IconThemeData(color: accent, size: 22),
      unselectedIconTheme: IconThemeData(color: mutedFg, size: 22),
      selectedLabelTextStyle: TextStyle(
        color: accent,
        fontWeight: FontWeight.w600,
        fontSize: 12,
      ),
      unselectedLabelTextStyle: TextStyle(
        color: mutedFg,
        fontWeight: FontWeight.w500,
        fontSize: 12,
      ),
    ),
    navigationBarTheme: NavigationBarThemeData(
      backgroundColor: surface,
      elevation: 0,
      surfaceTintColor: Colors.transparent,
      indicatorColor: RlsendColors.softTint(accent, brightness),
      iconTheme: WidgetStateProperty.resolveWith((states) {
        final selected = states.contains(WidgetState.selected);
        return IconThemeData(color: selected ? accent : mutedFg, size: 22);
      }),
      labelTextStyle: WidgetStateProperty.resolveWith((states) {
        final selected = states.contains(WidgetState.selected);
        return TextStyle(
          fontSize: 12,
          fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
          color: selected ? accent : mutedFg,
        );
      }),
    ),
    snackBarTheme: SnackBarThemeData(
      behavior: SnackBarBehavior.floating,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      elevation: 0,
    ),
    textTheme: TextTheme(
      titleLarge: TextStyle(
        fontSize: 20,
        fontWeight: FontWeight.w700,
        color: fg,
        letterSpacing: -0.35,
      ),
      titleMedium: TextStyle(
        fontSize: 15,
        fontWeight: FontWeight.w600,
        color: fg,
        letterSpacing: -0.15,
      ),
      titleSmall: TextStyle(
        fontSize: 14,
        fontWeight: FontWeight.w600,
        color: fg,
      ),
      bodyMedium: TextStyle(fontSize: 13.5, height: 1.45, color: fg),
      bodySmall: TextStyle(fontSize: 12, height: 1.38, color: mutedFg),
    ),
  );
}

Widget wrapTabContent(List<Widget> children) {
  return Align(
    alignment: Alignment.topCenter,
    child: ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 860),
      child: ListView(
        padding: const EdgeInsets.fromLTRB(20, 18, 20, 28),
        children: children,
      ),
    ),
  );
}

class SectionHeader extends StatelessWidget {
  const SectionHeader(this.title, {super.key, this.trailing});

  final String title;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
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
}
