**The HID usage to evdev key code table** for the USB keyboard driver: the usage ids a boot report
names, and the evdev code each one maps to ([`evdev_code`]).

# Where the table comes from

[`evdev_code`]'s table, modifier rows included, comes from two public documents, and every row
carries both in its comment:

- The usage id and its name come from the USB-IF *HID Usage Tables for USB*, version 1.5
  (`hut1_5.pdf`, dated 2024-01-08), section 10, the Keyboard/Keypad page. A row's comment gives the
  usage name without the page's `Keyboard` prefix.
- Each number is the value of the `KEY_*` name that matches that usage name, read from FreeBSD's
  `sys/dev/evdev/input-event-codes.h` at
  `freebsd/freebsd-src@f5f924ebd30937ca3935e2ed65c434a75f05b5ef` (BSD-2-Clause). That header is an
  Application Binary Interface (ABI): its numbers are the interface itself, the same numbers every
  evdev system uses, and the table takes the numbers and the names, no text.

Most names match on their face (`F1` is `KEY_F1`); where they do not, the Usage Tables decide:

- 0x2a `DELETE (Backspace)` is `KEY_BACKSPACE` and 0x4c `Delete Forward` is `KEY_DELETE`, by
  footnotes 4 and 8: the first backs up the cursor, the second deletes in place.
- 0xe3 and 0xe7, `Left GUI` and `Right GUI`, are `KEY_LEFTMETA` and `KEY_RIGHTMETA`, because
  footnotes 33 and 34 list the Sun Meta key among the GUI keys.
- 0x64 `Non-US \ and |` is `KEY_102ND`, the 102nd key beside the left Shift by footnote 10, and
  0x65 `Application` is `KEY_COMPOSE`, named the Windows key and Compose by footnote 11.
- 0x87 to 0x8b, `International1` to `International5`, are `KEY_RO`, `KEY_KATAKANAHIRAGANA`,
  `KEY_YEN`, `KEY_HENKAN` and `KEY_MUHENKAN`, the legends the Usage Tables' Japanese table gives
  them (ろ, ひらがな and カタカナ, ¥, 変換, 無変換).

# The table's choices

The sources leave six things open, and the table chose them. Two of them, 0x74 and 0x86, are rows
where Linux's table differs (below); the other four agree with it.

- **Usage 0x32 (`Non-US # and ~`) is `KEY_BACKSLASH`.** The header has no key for it. The usage sits
  at Advanced Technology (AT) 101-key position 42, beside Return, and footnote 5 gives `\` and `|`
  as its United States (US) legends, so a US layout reads it as the backslash key.
- **Usage 0x46 (`PrintScreen`) is `KEY_SYSRQ`.** The header also has `KEY_PRINT`, but the Usage
  Tables give printing its own usage on the Consumer page, `AC Print` (0x208), a command and not a
  keyboard key. System Request is the function a personal computer (PC) keyboard puts on the
  Print Screen keycap.
- **A usage named for two legends takes the first.** `Keypad Num Lock and Clear` (0x53) is
  `KEY_NUMLOCK`, and `Keypad 1 and End` (0x59) through `Keypad . and Delete` (0x63) are the
  keypad keys `KEY_KP1` through `KEY_KPDOT`. The second legend is what the key does in another
  mode, which the keymap decides, and the Usage Tables give Clear its own usages (0x9c, 0xd8).
- **A usage whose only match is another page's key takes it.** `Power`, `Help`, `Stop`, `Undo`,
  `Cut`, `Copy`, `Paste` and `Find` (0x66, 0x75, 0x78, 0x7a to 0x7e) each match one header name
  on its face (`KEY_POWER`, `KEY_HELP`, `KEY_STOP`, `KEY_UNDO`, `KEY_CUT`, `KEY_COPY`,
  `KEY_PASTE`, `KEY_FIND`). FreeBSD's `sys/dev/hid/hcons.c` at the header's revision
  (BSD-2-Clause) maps Consumer page usages to all eight, and no keyboard key competes for them.
  `Keypad Equal Sign` (0x86, footnote 14) is `KEY_KPEQUAL`, as is `Keypad =` (0x67).
- **0x74 `Execute` has no code.** No header name matches it.
- **0x82 to 0x84, the locking Caps, Num and Scroll Lock, have no code.** Footnote 12 says each
  is held in the report while the lock is on, so a press and a release would toggle a keymap
  twice for one change. Keyboards are expected to send the non-locking keys (0x39, 0x53, 0x47).

# Where Linux differs

Linux's `hid_keyboard[]` in `drivers/hid/hid-input.c` at
`torvalds/linux@cbbddb6b08cc9900a87cccaa9b22bbe06aa4f50a` (GPL-2.0-or-later) agrees with this
table on 140 of its 144 rows. The four that differ are these, and in each the Usage Tables' name
decides:

- **0x74 `Execute`** has no code in this table and is `KEY_OPEN` there. The Usage Tables give
  opening its own usage on the Consumer page, `AC Open` (0x202), which FreeBSD's `hcons.c` maps to
  `KEY_OPEN`, and no header name matches Execute.
- **0x76 `Menu`** is `KEY_MENU` in this table and `KEY_PROPS` there. The names match on their face.
- **0x77 `Select`** is `KEY_SELECT` in this table and `KEY_FRONT` there. The names match on their
  face, and Linux's table holds one byte per usage, which cannot hold `KEY_SELECT`, 353.
- **0x86 `Keypad Equal Sign`** is `KEY_KPEQUAL` in this table and has no code there.

Two of the four, 0x74 and 0x86, are among the table's choices above; 0x76 and 0x77 are matches the
names settle.

# Cross-check

A test, `the_table_matches_its_linux_cross_check`, records a comparison with Linux's `hid_keyboard[]`
and fails when the table changes, so a changed row reruns it. The test's comment gives the revision
and the result. The module copies no Linux driver text.

The comparison reads that array's entries for usages 0x04 to 0x8b and 0xe0 to 0xe7 as numbers and
compares them with [`evdev_code`], a hole in the table matching `unk` (`KEY_UNKNOWN`), which an
unmapped entry holds there. The test pins the result instead: a fingerprint of the 144 numbers
(`0x4435_0d80`, FNV-1a over each code's two little-endian bytes in usage order, a hole as 0). A
changed row fails it, and whoever changes the row reruns the comparison and writes its result in
the test's comment. Where the two differ, the Usage Tables decide, unless someone shows them wrong.
