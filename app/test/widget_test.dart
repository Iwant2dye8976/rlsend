import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rlsend_app/main.dart';

void main() {
  testWidgets('renders boot error cleanly when native lib is absent', (tester) async {
    await tester.pumpWidget(const RlsendApp(bootError: 'missing dll'));
    expect(find.text('rlsend'), findsOneWidget);
    expect(find.textContaining('missing dll'), findsOneWidget);
    expect(find.byType(NavigationRail), findsOneWidget);
  });
}
