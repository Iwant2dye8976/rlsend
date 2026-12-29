import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rlsend_app/main.dart';
import 'package:rlsend_app/src/rust/api.dart' as api;
import 'package:rlsend_app/src/ui/theme.dart';
import 'package:rlsend_app/src/ui/transfer_progress_panel.dart';

void main() {
  testWidgets('renders boot error cleanly when native lib is absent', (tester) async {
    await tester.pumpWidget(const RlsendApp(bootError: 'missing dll'));
    expect(find.text('rlsend'), findsOneWidget);
    expect(find.textContaining('missing dll'), findsOneWidget);
    expect(find.byType(NavigationRail), findsOneWidget);
  });

  test('groupTransferFiles separates standalone files and folders', () {
    final files = [
      api.FileProgressView(
        relPath: 'report.pdf',
        doneBytes: BigInt.from(500),
        totalBytes: BigInt.from(1000),
        completed: false,
      ),
      api.FileProgressView(
        relPath: 'photos/a.jpg',
        doneBytes: BigInt.from(100),
        totalBytes: BigInt.from(100),
        completed: true,
      ),
      api.FileProgressView(
        relPath: 'photos/sub/b.jpg',
        doneBytes: BigInt.from(50),
        totalBytes: BigInt.from(300),
        completed: false,
      ),
    ];

    final groups = groupTransferFiles(files);
    expect(groups.length, 2);
    expect(groups[0].isFolder, false);
    expect(groups[0].name, 'report.pdf');
    expect(groups[1].isFolder, true);
    expect(groups[1].name, 'photos');
    expect(groups[1].doneFiles, 1);
    expect(groups[1].totalFiles, 2);
  });

  test('formatEta formats durations and states cleanly', () {
    expect(formatEta(null, completed: true), 'Done');
    expect(formatEta(42, paused: true), 'Paused');
    expect(formatEta(null), 'Calculating...');
    expect(formatEta(0), '< 1s left');
    expect(formatEta(18), '18s left');
    expect(formatEta(135), '2m 15s left');
    expect(formatEta(3840), '1h 04m left');
  });

  testWidgets('TransferProgressPanel shows receiver ETA and expands folders', (tester) async {
    final progress = api.ProgressView(
      direction: 'receive',
      peerName: 'laptop',
      doneBytes: BigInt.from(1500),
      totalBytes: BigInt.from(3000),
      doneFiles: 1,
      totalFiles: 3,
      bytesPerSec: BigInt.from(500),
      etaSecs: BigInt.from(3),
      paused: false,
      files: [
        api.FileProgressView(
          relPath: 'notes.txt',
          doneBytes: BigInt.from(500),
          totalBytes: BigInt.from(1000),
          completed: false,
        ),
        api.FileProgressView(
          relPath: 'archive/one.bin',
          doneBytes: BigInt.from(1000),
          totalBytes: BigInt.from(1000),
          completed: true,
        ),
        api.FileProgressView(
          relPath: 'archive/two.bin',
          doneBytes: BigInt.from(0),
          totalBytes: BigInt.from(1000),
          completed: false,
        ),
      ],
    );

    await tester.pumpWidget(
      MaterialApp(
        theme: buildRlsendTheme(Brightness.light),
        home: Scaffold(
          body: SingleChildScrollView(
            child: TransferProgressPanel(
              progress: progress,
              onTogglePause: () {},
              onCancel: () {},
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Receiving from laptop'), findsOneWidget);
    expect(find.text('3s left'), findsOneWidget);
    expect(find.text('notes.txt'), findsOneWidget);
    expect(find.text('archive'), findsOneWidget);
    expect(find.text('one.bin'), findsNothing);

    await tester.tap(find.text('archive'));
    await tester.pumpAndSettle();

    expect(find.text('one.bin'), findsOneWidget);
    expect(find.text('two.bin'), findsOneWidget);
  });
}
