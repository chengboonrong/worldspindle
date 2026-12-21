# ADR 0009 · Selectors for cross-platform UI frameworks

## Context
On 20 and 21 December 2026, a private Flutter shop app (Flutter 3.47.9, local Supabase) ran on an iOS 27.0 simulator and on Android API 36.1 through Simee. Its accessibility tree differed from the native Greeter fixtures in four ways, each of which stopped a scenario:
- Flutter merges a widget's texts into one label with line breaks, such as `Home` over `Tab 1 of 5`, or a product card's name, price and stock. Selector `text` had to equal the whole label, and it cannot contain a line break.
- A text field and the heading above it share a label (`WhatsApp number`, `6-digit code`), so a `type_text` selector matched twice. Once filled, an iOS field shows its value, not its label. On Android, Flutter puts a field's label only in `hint`, which Worldspindle did not read.
- A tap made while the sign-in page slid in did nothing.
- An element outside its scroll view had an empty frame at the origin. `scroll_to` counted that as on screen, and `tap` then tapped (0, 0).
- On Android, `type_text` right after the tap lost the first key of `123456789` in each of three runs. Typed again after the keyboard reported itself shown (242 ms after a cold first tap), all nine keys arrived.

Flutter keeps widget `Key`s out of the tree, so `id` selectors cannot reach the app's own test keys.

## Decision
- An element carries `label`, the accessible name behind its text when the two differ: an iOS `AXLabel` behind an `AXValue`, or an Android `content-desc` or `hint` behind `text`. Android falls back to `hint` for `text`.
- Selector `text` matches the element's text or label, whole or as one line. A part of a line never matches.
- An element carries `editable`: iOS `TextField`, `SecureTextField`, `SearchField` and `TextView`, Android classes ending in `EditText` or `AutoCompleteTextView`. `type_text` and `clear_text` consider only these.
- Taps and swipes on an element wait until its frame is non-empty and the same in two reads 250 ms apart. An empty frame is never visible to `scroll_to`.
- On Android, `type_text` waits up to 5 s for `dumpsys input_method` to report `mInputShown=true` before it types, then types anyway. The step's `timeout_ms` still bounds the wait, so a step needs more than 5 s for the fallback to be reached.

## Consequences
- Scenarios for Flutter and React Native apps can select by visible text without the app adding identifiers. A short line such as `Save` can now match more elements than before, which is an error, as any ambiguity is.
- `type_text` on an element that is not a text field now times out instead of tapping it.
- Each tap costs at least one extra 250 ms read. An element that never stops moving makes the step time out.
- Not addressed: a keyboard that covers the field to tap next. Neither driver reports the keyboard's frame, so scenarios close it first. A `hide_keyboard` operation would remove that step.
