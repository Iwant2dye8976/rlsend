import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rlsend_app/main.dart';
import 'package:rlsend_app/src/rust/api.dart' as api;
import 'package:rlsend_app/src/ui/file_icons.dart';
import 'package:rlsend_app/src/ui/pair_device_card.dart';
import 'package:rlsend_app/src/ui/status_banner.dart';
import 'package:rlsend_app/src/ui/theme.dart';
import 'package:rlsend_app/src/ui/transfer_progress_panel.dart';

void main() {
  testWidgets('renders boot error cleanly when native lib is absent', (tester) async {
    await tester.pumpWidget(const RlsendApp(bootError: 'missing dll'));
    expect(find.text('rlsend'), findsOneWidget);
    expect(find.textContaining('missing dll'), findsOneWidget);
    expect(find.byType(NavigationRail), findsOneWidget);
  });

  test('visualForItem assigns distinct icons for file types and folders', () {
    final audio = visualForItem('song.mp3', isFolder: false, brightness: Brightness.dark);
    final image = visualForItem('photo.png', isFolder: false, brightness: Brightness.dark);
    final exe = visualForItem('setup.exe', isFolder: false, brightness: Brightness.dark);
    final zip = visualForItem('backup.zip', isFolder: false, brightness: Brightness.dark);
    final folder = visualForItem('assets', isFolder: true, brightness: Brightness.dark);

    expect(audio.kindLabel, 'Audio');
    expect(image.kindLabel, 'Image');
    expect(exe.kindLabel, 'App');
    expect(zip.kindLabel, 'Archive');
    expect(folder.kindLabel, 'Folder');
    expect({audio.icon, image.icon, exe.icon, zip.icon, folder.icon}.length, 5);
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

  testWidgets('StickyProgressBar shows pause and cancel controls for send and receive', (tester) async {
    bool pausedToggled = false;
    bool cancelled = false;
    for (final dir in ['send', 'receive']) {
      pausedToggled = false;
      cancelled = false;
      final progress = api.ProgressView(
        direction: dir,
        peerName: 'pixel',
        doneBytes: BigInt.from(500),
        totalBytes: BigInt.from(1000),
        doneFiles: 1,
        totalFiles: 2,
        bytesPerSec: BigInt.from(250),
        etaSecs: BigInt.from(2),
        paused: false,
        files: const [],
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: buildRlsendTheme(Brightness.dark),
          home: Scaffold(
            body: StickyProgressBar(
              progress: progress,
              onTap: () {},
              onTogglePause: () => pausedToggled = true,
              onCancel: () => cancelled = true,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(
        find.text(dir == 'send' ? 'Sending to pixel' : 'Receiving from pixel'),
        findsOneWidget,
      );
      expect(find.text('50%'), findsOneWidget);
      await tester.tap(find.byTooltip('Pause transfer'));
      await tester.tap(find.byTooltip('Cancel all'));
      expect(pausedToggled, true);
      expect(cancelled, true);

      final pausedProgress = api.ProgressView(
        direction: dir,
        peerName: 'pixel',
        doneBytes: BigInt.from(500),
        totalBytes: BigInt.from(1000),
        doneFiles: 1,
        totalFiles: 2,
        bytesPerSec: BigInt.from(250),
        etaSecs: BigInt.from(2),
        paused: true,
        files: const [],
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: buildRlsendTheme(Brightness.dark),
          home: Scaffold(
            body: StickyProgressBar(
              progress: pausedProgress,
              onTap: () {},
              onTogglePause: () {},
              onCancel: () {},
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find.text(
          dir == 'send'
              ? 'Paused sending to pixel'
              : 'Paused receiving from pixel',
        ),
        findsOneWidget,
      );
      expect(find.textContaining('0 B/s · Paused'), findsOneWidget);
      expect(find.byTooltip('Resume transfer'), findsOneWidget);
    }
  });

  testWidgets('TransferGroupRow supports per-item cancel and cancelled state', (tester) async {
    bool cancelled = false;
    final item = TransferGroupItem(
      name: 'track.m4a',
      isFolder: false,
      files: [
        api.FileProgressView(
          relPath: 'track.m4a',
          doneBytes: BigInt.from(400),
          totalBytes: BigInt.from(1000),
          completed: false,
        ),
      ],
    );

    await tester.pumpWidget(
      MaterialApp(
        theme: buildRlsendTheme(Brightness.dark),
        home: Scaffold(
          body: TransferGroupRow(
            item: item,
            bytesPerSec: 200,
            paused: false,
            onCancel: () => cancelled = true,
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('Cancel file'));
    expect(cancelled, true);

    await tester.pumpWidget(
      MaterialApp(
        theme: buildRlsendTheme(Brightness.dark),
        home: Scaffold(
          body: TransferGroupRow(
            item: item,
            bytesPerSec: 200,
            paused: false,
            cancelled: true,
            onCancel: () {},
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Cancelled'), findsOneWidget);
    expect(find.byTooltip('Cancel file'), findsNothing);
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
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Items (2)'), findsOneWidget);
    expect(find.text('notes.txt'), findsOneWidget);
    expect(find.text('archive'), findsOneWidget);
    expect(find.text('one.bin'), findsNothing);

    await tester.tap(find.text('archive'));
    await tester.pumpAndSettle();

    expect(find.text('one.bin'), findsOneWidget);
    expect(find.text('two.bin'), findsOneWidget);
  });

  testWidgets('PairDeviceCard prioritizes LAN IPv4 and toggles extra addresses', (tester) async {
    String? copiedAddr;
    bool uriCopied = false;
    bool fpCopied = false;

    await tester.pumpWidget(
      MaterialApp(
        theme: buildRlsendTheme(Brightness.dark),
        home: Scaffold(
          body: SizedBox(
            width: 720,
            child: PairDeviceCard(
              pairingUri: 'rlsend://pair?ip=192.168.1.120&port=41234',
              lanIps: const [
                '2001:ee0:40e1:92cf::1',
                '26.95.47.4',
                '172.20.176.1',
                '192.168.1.120',
                'fdfd::1a5f:2f04',
              ],
              port: 41234,
              fingerprint: '952805a7cd2c820fba49885dbcaf53d6ec6424247422c9472d8c7fda5ee75e0b',
              onCopyUri: () => uriCopied = true,
              onCopyAddress: (addr) => copiedAddr = addr,
              onCopyFingerprint: () => fpCopied = true,
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Pair this device'), findsOneWidget);
    expect(find.text(':41234'), findsOneWidget);
    expect(find.text('192.168.1.120'), findsOneWidget);
    expect(find.text('+2 more'), findsOneWidget);
    expect(find.text('2001:ee0:40e1:92cf::1'), findsNothing);

    await tester.tap(find.text('+2 more'));
    await tester.pumpAndSettle();
    expect(find.text('2001:ee0:40e1:92cf::1'), findsOneWidget);

    await tester.tap(find.text('192.168.1.120'));
    await tester.tap(find.text('Copy'));
    await tester.tap(find.text('952805a7cd2c820f…'));

    expect(copiedAddr, '192.168.1.120:41234');
    expect(uriCopied, true);
    expect(fpCopied, true);
  });

  test('humanizeStatusMessage formats raw byte counts', () {
    expect(
      humanizeStatusMessage('Received 4 file(s) (8780867076 B) — Redmi Turbo 3'),
      'Received 4 file(s) (8.18 GiB) — Redmi Turbo 3',
    );
    expect(humanizeStatusMessage('Settings saved'), 'Settings saved');
  });

  testWidgets('StatusToastBanner shows persistent sending pill and close button', (tester) async {
    bool dismissed = false;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildRlsendTheme(Brightness.dark),
        home: Scaffold(
          body: StatusToastBanner(
            message: 'Sending 4 item(s)...',
            tone: NotificationTone.active,
            visible: true,
            persistent: true,
            onClose: () => dismissed = true,
          ),
        ),
      ),
    );
    await tester.pump();

    expect(find.text('Sending 4 item(s)...'), findsOneWidget);
    expect(find.text('Sending'), findsOneWidget);
    await tester.tap(find.byTooltip('Dismiss'));
    expect(dismissed, true);
  });

  testWidgets('ReceiveCompleteDialog wires Open, Show in folder, and Close', (tester) async {
    bool opened = false;
    bool shownInFolder = false;
    bool closed = false;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildRlsendTheme(Brightness.dark),
        home: Scaffold(
          body: ReceiveCompleteDialog(
            message: 'Received 1 file(s) (1.0 KiB) — phone',
            outDir: 'C:\\Downloads\\rlsend',
            onOpen: () => opened = true,
            onShowInFolder: () => shownInFolder = true,
            onClose: () => closed = true,
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Transfer complete'), findsOneWidget);
    expect(find.byIcon(Icons.file_open_rounded), findsOneWidget);
    expect(find.byIcon(Icons.folder_open_rounded), findsOneWidget);
    await tester.tap(find.text('Open'));
    await tester.tap(find.text('Show in folder'));
    await tester.tap(find.text('Close'));
    expect(opened, true);
    expect(shownInFolder, true);
    expect(closed, true);
  });
}
