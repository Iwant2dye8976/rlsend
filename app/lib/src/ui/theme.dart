import 'package:flutter/material.dart';

/// RLSend Flat Design tokens derived from the UI/UX Pro Max design system:
/// clean 2D surfaces, hairline borders, zero heavy shadows, folder blue + file amber.
abstract final class RlsendColors {
  // Brand & semantic accents
  static const Color primary = Color(0xFF2563EB); // Folder / primary action blue
  static const Color primaryHover = Color(0xFF1D4ED8);
  static const Color secondary = Color(0xFF3B82F6);
  static const Color amber = Color(0xFFD97706); // File / paused accent amber
  static const Color success = Color(0xFF059669); // Completed / trusted emerald
  static const Color destructive = Color(0xFFDC2626); // Cancel / reject / remove

  // Light palette
  static const Color lightBg = Color(0xFFF8FAFC);
  static const Color lightSurface = Color(0xFFFFFFFF);
  static const Color lightMuted = Color(0xFFF1F5FD);
  static const Color lightBorder = Color(0xFFE4ECFC);
  static const Color lightFg = Color(0xFF0F172A);
  static const Color lightMutedFg = Color(0xFF475569);

  // Dark palette
  static const Color darkBg = Color(0xFF0B1120);
  static const Color darkSurface = Color(0xFF111827);
  static const Color darkMuted = Color(0xFF1E293B);
  static const Color darkBorder = Color(0xFF1F2D45);
  static const Color darkFg = Color(0xFFF1F5F9);
  static const Color darkMutedFg = Color(0xFF94A3B8);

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
      base.withValues(alpha: b == Brightness.dark ? 0.18 : 0.11);
}

ThemeData buildRlsendTheme(Brightness brightness) {
  final isDark = brightness == Brightness.dark;
  final bg = RlsendColors.background(brightness);
  final surface = RlsendColors.surface(brightness);
  final muted = RlsendColors.muted(brightness);
  final border = RlsendColors.border(brightness);
  final fg = RlsendColors.fg(brightness);
  final mutedFg = RlsendColors.mutedFg(brightness);

  final scheme = ColorScheme(
    brightness: brightness,
    primary: RlsendColors.primary,
    onPrimary: Colors.white,
    primaryContainer: RlsendColors.softTint(RlsendColors.primary, brightness),
    onPrimaryContainer: isDark ? const Color(0xFF93C5FD) : const Color(0xFF1E3A8A),
    secondary: RlsendColors.secondary,
    onSecondary: Colors.white,
    secondaryContainer: muted,
    onSecondaryContainer: fg,
    tertiary: RlsendColors.amber,
    onTertiary: Colors.white,
    tertiaryContainer: RlsendColors.softTint(RlsendColors.amber, brightness),
    onTertiaryContainer: isDark ? const Color(0xFFFCD34D) : const Color(0xFF92400E),
    error: RlsendColors.destructive,
    onError: Colors.white,
    errorContainer: RlsendColors.softTint(RlsendColors.destructive, brightness),
    onErrorContainer: isDark ? const Color(0xFFFCA5A5) : const Color(0xFF991B1B),
    surface: surface,
    onSurface: fg,
    onSurfaceVariant: mutedFg,
    outline: border,
    outlineVariant: border,
    shadow: Colors.transparent,
    scrim: Colors.black54,
    inverseSurface: isDark ? RlsendColors.lightSurface : RlsendColors.darkSurface,
    onInverseSurface: isDark ? RlsendColors.lightFg : RlsendColors.darkFg,
    inversePrimary: const Color(0xFF60A5FA),
  );

  final btnShape = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(10),
  );
  const btnPadding = EdgeInsets.symmetric(horizontal: 18, vertical: 12);
  const minBtnSize = Size(0, 44);
  const btnText = TextStyle(fontSize: 14, fontWeight: FontWeight.w600);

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
        side: BorderSide(color: border, width: 1.25),
        foregroundColor: fg,
        backgroundColor: surface,
        textStyle: btnText,
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        minimumSize: const Size(0, 40),
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        shape: btnShape,
        textStyle: btnText,
      ),
    ),
    iconButtonTheme: IconButtonThemeData(
      style: IconButton.styleFrom(
        minimumSize: const Size(42, 42),
        shape: btnShape,
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: isDark ? RlsendColors.darkBg : RlsendColors.lightBg,
      contentPadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 14),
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
        borderSide: const BorderSide(color: RlsendColors.primary, width: 1.6),
      ),
    ),
    navigationRailTheme: NavigationRailThemeData(
      backgroundColor: surface,
      indicatorColor: RlsendColors.softTint(RlsendColors.primary, brightness),
      selectedIconTheme: const IconThemeData(color: RlsendColors.primary),
      unselectedIconTheme: IconThemeData(color: mutedFg),
      selectedLabelTextStyle: const TextStyle(
        color: RlsendColors.primary,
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
      indicatorColor: RlsendColors.softTint(RlsendColors.primary, brightness),
      labelTextStyle: WidgetStateProperty.resolveWith((states) {
        final selected = states.contains(WidgetState.selected);
        return TextStyle(
          fontSize: 12,
          fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
          color: selected ? RlsendColors.primary : mutedFg,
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
        letterSpacing: -0.3,
      ),
      titleMedium: TextStyle(
        fontSize: 15,
        fontWeight: FontWeight.w600,
        color: fg,
        letterSpacing: -0.1,
      ),
      titleSmall: TextStyle(
        fontSize: 14,
        fontWeight: FontWeight.w600,
        color: fg,
      ),
      bodyMedium: TextStyle(fontSize: 14, height: 1.45, color: fg),
      bodySmall: TextStyle(fontSize: 12.5, height: 1.4, color: mutedFg),
    ),
  );
}
