# The document view (`rweb-flow`)

`rweb-flow` shows a `rweb::doc::Document` of any length: it lays out only what is near the
viewport, keeps the reader's place while estimates turn into exact heights, selects across
blocks that were never on screen, copies as plain text or Markdown, and finds text in the whole
document in well under a millisecond.

It has two layers:

- **The core** (`Flow<S: Shaper>`), with no window and no clock. It owns the document, its text
  index, the virtualizer, the retained layouts, the shaping cache, the selection, the find
  state and which link the keyboard is at, and decides every transition between them. It paints
  through a `Painter` trait. It builds for `wasm32-unknown-unknown`.
- **The GPUI element** (feature `gpui`): the `DocumentFlow` entity, which
  turns input into calls on a `Flow<GpuiShaper>` and paints with GPUI. The runtime's
  `rweb_runtime::gpui::TabView` uses it for every document page.

## Units

All geometry is in `Lu`, integer sixty-fourths of a pixel. Sums of heights are exact, so a
prefix sum never drifts and two runs of the same layout agree to the bit.

## The virtualizer and the anchoring rule

Block heights live in a Fenwick tree (`fenwick::HeightTree`): O(N) build from estimates,
O(log N) point update when a block gets its exact height, O(log N) `prefix_sum` (a block's top)
and O(log N) `find_block_at_offset` by binary descent (one pass down from the highest power of
two). A document edit replaces a range of blocks: equal-length ranges are point updates; a
changed count splices the heights and rebuilds the tree in O(N) (about a quarter of a
millisecond at 100,000 blocks), once per edit.

**The scroll position is an anchor: the block at the top of the viewport and the offset into
it.** That is its only representation; the pixel offset is derived. Consequences:

- A block above the anchor changing height (an estimate replaced by the exact height, an image
  that learned its size) leaves the anchor alone, so the content the reader sees does not move;
  the derived pixel offset moves by the difference.
- If the anchor block itself shrinks under the anchor offset, the anchor is renormalized from
  the previous pixel offset.
- After every change the position is clamped to `0..=content - viewport`.
- Splices: an anchor after the replaced range follows its block; an anchor inside it moves to
  the replacement's first block keeping its offset; a view at the very top stays at the top (as
  CSS scroll anchoring does), so content inserted at the start is shown, not skipped; a
  document with no block in common with the previous one starts at the top.
- A width change re-estimates every block and keeps the anchor block, scaling the offset into
  it by the block's new height over its old one. Where the old one was exact the block is laid out at
  once, so the new one is too, and the same line stays at the top however often the width changes.
- Another theme lays all text out anew too, and the anchor is found again from the line the reader is at
  (see [Another size of the text](#another-size-of-the-text)).

## Laziness

Every block starts with an estimate from its text length (`theme.estimate_char_width_percent`
of the font size per byte, wrapped at the column width; fixed parts such as padding, table
rows and image placeholders are computed exactly). `Flow::prepare`, called before each frame,
lays out the blocks in the viewport plus an overscan of half a viewport (at least 200 px) on
each side, replacing their estimates (anchored), and repeats until the set is stable. Layouts
of blocks more than three overscans away are dropped; their exact heights stay.

Anything that needs geometry off screen lays the block out on demand: hit testing during a
drag, selection rectangles, and jumps. `Flow::reveal` (used by find) scrolls to a target: it lays out the
target's block and then those that come into view, the nearest to the target first, repeating until none of
them is an estimate. So the target lands where asked even when the estimates were off, and nothing is laid
out that is not in view then.

## A place that was kept

`DocumentFlow::show_at` has a view at a place it had before: the reader comes back to a document, now or in
another run of the program. The place is an anchor, so its pixels are of the width it was kept in, and of the
theme, which is told with it. The view may not be able to be there yet: it is narrower or wider for a moment,
or the document is still arriving and there is too little below the place. So the view is held to it. Whenever
something changed it is found again from the anchor as it was kept, never from where the frame before had it,
and the view is as near to it as it can be. That way a view that gets its real width late shows the line that
was read, and nothing creeps from one start to the next. `DocumentFlow::place` is what an embedder keeps: the
place the view is held to, and its theme, as long as it is, else the anchor and the theme there is.
`DocumentFlow::is_on_its_way` says whether the view is only near it yet.

In another theme the view is held to the line that was read at the place, at the height it had, as if the
theme had changed there (`Flow::show_at`). Nor does a theme that changes later end it: the view goes on to the
same place in that. To find it all is estimated twice, so that is done only for a new theme or width, and as
long as the view is not there for what arrives.

It ends when the reader scrolls. While the view is only near the place it also ends when they go to a
link or a match, or press in the text, so nothing moves away under their hand. `DocumentFlow::stay` ends it for
an embedder that lets the reader change the width: from then on the line at the top stays there, as in any
view. In a width it was not kept in the anchor is another line, the same number of pixels down in its block;
nothing says which width that was.

## Another size of the text

`Theme::scaled(num, den)` is a theme at another size: every length of it times `num / den`, the width of
the column with the rest, so a page in it is the same one, larger or smaller, where the view has the room.
A line that is there (a rule, the border of a table, the bar of a quotation, the line under a link, the ring
around one) never gets thinner than a pixel, or than it was if that was less, and one that is a whole number
of pixels thick stays that, the nearest: else some lines of a table would be drawn thicker than others. Scale
the theme of the normal size each time and not the one shown, and a size that comes back is the one it was.
What is no length of the theme stays as it is: an image has its own size, up to the width of the column, and
the scrollbar is the view's.

`Flow::set_theme` shows the document in another theme. It lays all text out anew: every block gets a new
estimate, and what is in view is laid out. The reader stays where they are:

- **The place.** It is the first line in view, all of it (a line that less than a pixel is missing of is),
  by its first byte. After the change the line that has that byte begins at the same height of the view,
  also in the middle of a long paragraph whose lines break elsewhere now. Above it is as much as there is
  room for: at a smaller size a line may come into view there that was not.
- Where no line begins in the view, the line counts that goes on into it, and where there is none
  either, as in an image higher than the view, the part of the block that is at the top stays there. The
  description of an image does not count, for the image is drawn over it.
- A view that shows the top of the document goes on showing it, and nothing is laid out for that before
  the next frame.
- **The place is held.** The line that has the byte may begin before it, so a place that was read again
  with each change would go up in the text a little every time. It stays the one that was read first while
  the line is where it was put, so several changes before a frame are one, and a size that comes back
  shows what it showed. That is also so when the document had too little above or below the place in
  between, at a size where all of it fits into the view, say. Once the reader scrolls, or goes to a match or
  a link that was not in view, the next change reads where they are then; `Flow::scroll_to` says so even
  where it moves nothing.
- The selection, the find with its matches and the current one, the link the keyboard is at and the sizes of
  the images are not touched: the first are places in the text. None of them scrolls anything.
- Blocks that arrive afterwards are laid out as the rest is.

The theme that is there already changes nothing.

An anchor (`Flow::anchor`) counts at the size it was read at. An embedder that keeps one, to go back to the
document later, keeps that size with it and tells both: `Flow::show_at`, or for a view
`DocumentFlow::show_at` (see [A place that was kept](#a-place-that-was-kept)).

## Document updates

`Flow::set_document` compares block content hashes (BLAKE3 over each block's value). The
common prefix and suffix keep their text index, exact heights and retained layouts; only the
blocks in between are flattened, estimated and (when visible) laid out again. Since shaping is
cached by paragraph content, a re-laid-out block reuses the shaping of its unchanged
paragraphs. The selection survives when it is outside the replaced blocks and is cleared
otherwise. An active find query runs again on the new document: the current match stays the match it
was when its block is one that stayed, and there is none otherwise, so a document that changes never
scrolls to a match. By the same rule the keyboard stays at its link, or is at none. Setting the same
document again does nothing.

`Flow::append` is for a document that is still arriving. It touches nothing of the blocks that are
there: they are not hashed, flattened or laid out again, so a document that comes in many parts costs
what it does in one, plus the rebuild of the height tree once per part. The new blocks get their text
index and estimates. The scroll position is an anchor in a block that stays, so it does not move; a
selection stays, and one being dragged can go on into the new blocks. The keyboard stays at its link. An
active find query runs again
over the whole index: the current match stays the match it was, and a query that had found nothing has
no current match until the user steps to one, so text that arrives never scrolls the page.

A query whose results are still to come when the document changes either way (`Flow::begin_find` without
its `apply_find`) is answered then, over the new document, and goes to its first match as it would have.

## The shaping cache

`shaper::ShapeCache` holds two tiers in one least-recently-used list under one byte budget
(16 MiB by default, `set_budget` to change):

| Tier | Key | Value | Missed when |
|---|---|---|---|
| 1 | `ParaKey`: BLAKE3-128 of the paragraph text and of every style run (byte length, font key, size in Lu) and the base style | `ShapedParagraph`: glyphs (id, font, cluster, advance, offsets, style, bidi level, break/grapheme/space/tab/emoji flags), hard lines, style metrics, intrinsic min/max widths | the text, a font, a size or a weight changes |
| 2 | `(ParaKey, BreakParams)`: column width in whole pixels (or no wrap), tab width, line height percent | `ParagraphLines`: lines (bytes, glyphs, top, baseline, height, width) and each glyph's x | the width, tab stops or line height change |

A resize misses tier 2 and hits tier 1: only line breaking runs again (the tests check this
through the cache counters). Invalidation:

- Content and theme changes reach the keys, so stale entries are never hit; they age out.
- A shaper whose fonts change bumps `Shaper::generation`; the next `prepare` clears the cache,
  resolves the theme's fonts again and re-estimates the document.

Accounting: each entry is charged its vectors' capacities, its own size, and its share of the
hash table (key and slot, plus a control byte, over a 7/8 load factor) and of the recency index.
Eviction happens in one place (`insert`), oldest first, never evicting the entry being inserted.
Retained block layouts share their paragraphs with the cache through `Arc`, so a paragraph on
screen is counted once (in the cache) even if the cache evicted it.

The spec's tier-1 key was `(blake3_u64, font_id, size_q4, weight)`: a single style per
paragraph. Paragraphs here have inline style runs (bold, code, links), so the whole run list is
hashed into the key instead, with sizes in 1/64 px and weights folded into the resolved font.

## Shapers

`Shaper` resolves the theme's fonts, reports metrics, and shapes one run of one style and one
direction; everything else (splitting, bidi, breaking, positioning) is shared.

| | `HarfRustShaper` (default feature `harfrust`) | `GpuiShaper` (feature `gpui`) |
|---|---|---|
| Engine | HarfRust 0.16 (pure Rust port of HarfBuzz) | GPUI's platform text system (Core Text on macOS) |
| Fonts | only those added with `add_font` (bytes); closest family, then italic, then weight | the system's, by family name, with GPUI's fallback for missing glyphs |
| Scripts | full OpenType shaping (ligatures, kerning, marks, Arabic joining, Indic reordering) for any script the font covers | whatever the platform shapes |
| Emoji | as glyphs of the registered font, no color | color emoji, painted with `paint_emoji` |
| Used by | tests, benches, headless and wasm32 builds | the element |

The bundled test font is Fira Mono Medium (SIL Open Font License 1.1,
`crates/rweb-flow/fonts/`), used only by tests and benches (feature `testing`). It is
monospaced, so expected line breaks follow from one advance.

## Line breaking and text

- Break opportunities are UAX #14 from `icu_segmenter` with the rule-based data only:
  Thai, Lao, Khmer and Myanmar get no dictionary breaks, only the grapheme fallback below.
- Mandatory breaks: `\n`, `\r`, `\r\n` (one break), VT, FF, NEL, U+2028, U+2029. A line's
  byte range ends before its break.
- White space at the end of a line hangs. A word longer than the line breaks at the last
  grapheme cluster boundary (UAX #29) that fits, at least one grapheme per line.
- Tabs advance to the next multiple of `theme.tab_width` from the paragraph's left edge.
- Bidi: when a paragraph contains right-to-left characters, UAX #9 levels come from
  `unicode-bidi` with the base direction from the first strong character. Runs are split by
  level, shaped in their direction, stored in logical order, and reordered per line (rule L2).
  Bytes are never reordered or lost; selection and find work on logical byte ranges and
  highlight their visual pieces. Alignment flips for right-to-left paragraphs.
- Lines take CSS-like half leading: each line is as tall as `size × line height` of its
  largest style, or its ascent plus descent if larger.
- Inline text is shown as written: newlines in text and `LineBreak` spans are hard breaks, and
  white space is not collapsed.

## The text of a document

Each block flattens to one string (`flat::FlatBlock`): its leaf texts (paragraphs, headings,
list items, table cells in row-major order with the header as row 0, code, an image's
description and caption) joined by one `\n` each, with the structure kept beside it in
segments (kind, containers, list marker, inline runs with style and link). A rule has no text.
A position is `DocPos { block, offset }`, a byte offset into that string, always on a grapheme
cluster boundary (positions are snapped when made).

## Selection and copy

- `SelectionRange { anchor, focus }`: where it started and where it was extended to. Start and
  end are derived (`min`/`max`), never stored.
- `Selection` is the one state value: `None`, or `Active { range, granularity, unit }`.
  Granularity comes from the click count: characters, words (UAX #29 word boundaries within a
  segment), paragraphs (a segment: a paragraph, list item or table cell). Dragging extends by
  whole units and always keeps the first unit selected.
- Copy walks the model, not the screen, so blocks that were never laid out copy the same:
  - plain text: blocks separated by a blank line, segments by a newline, table cells in a row
    by a tab, no list markers. `Flow::selected_passage` is the same without the descriptions of
    images, which show only in the place of one that is not there: the words a user sees selected, for
    an embedder that quotes them;
  - Markdown: each block cut to the selected range (containers kept, list numbering continued
    from the first kept item, a table's header kept whole when only body rows are selected, an
    image or rule kept whole) and rendered by the SDK's Markdown renderer, the same code the
    server uses.
- Drag autoscroll is `selection::autoscroll_delta(pointer_y, height, ticks, params)`, a pure
  function: no scroll away from the edges, faster the further into or past an edge zone,
  capped per tick. The element calls it once per frame.

## Find

- `memchr::memmem` over each block's raw UTF-8, in document order. All occurrences are
  reported, overlapping ones included ("aa" occurs three times in "aaaa"). A match never spans
  two blocks; it may span style runs, and segments of one block when the query contains the
  `\n` between them.
- Case modes:
  - `Sensitive`: the same bytes.
  - `AsciiInsensitive`: the same bytes after mapping `A`..`Z` to `a`..`z`; every other byte must
    be identical (so `Ä` does not match `ä`).
  - `UnicodeInsensitive`: the same characters after replacing each character of both sides by
    its full Unicode lowercase mapping (`char::to_lowercase`). This is lowercasing, not case
    folding: `ß` does not match `ss`, final `ς` does not match `σ`. A match must start and end
    on character boundaries of the original text (a query cannot match half of the two
    characters `İ` lowercases to).
  The folded copies of a block's text are made on first use and kept with the index.
- The description of an image is not searched, as it is in no passage (`Flow::selected_passage`): the
  image is drawn over it, so a match there is one that nobody sees. It is not before the image is there
  either, so that nothing changes with that. Its caption is searched.
- At most `find::MAX_MATCHES` matches are kept, the first there are: one letter can be found more often
  than there is any use for, and who wrote the document decides how often. Where as many were found there
  may be others after the last one (`find::may_be_more`). `find::search_text` searches
  one text by the same rules, for a caller whose texts are no document.
- State: `Finder` holds `Idle`, `Pending { ticket, shown }` (the previous matches stay
  highlighted), or `Ready { query, options, document, matches, current }`. Each query bumps a
  generation; `search(index, ticket)` is a pure function that can run anywhere; `apply` takes
  only the newest ticket's results for the current document and reports anything else as
  `Stale`. A query that extends the previous one (same mode, same document) only re-checks the
  previous match starts, unless there may be more of them than were kept, or the query goes on inside of
  one character of the text (`i` is no match of `İ`, and `i̇` is one). Results come without a current
  match: going to one is a step of its own.
- `Flow::mark_find` marks the matches of a query and does nothing else: none is the current one, and
  nothing scrolls. For the query it has already it only answers its summary, and the current match and
  the place stay. An empty query clears.
- `Flow::find_from_here` goes to the first match from where the reader is, for who types a query. While
  the last match gone to is in view that is the place it begins at, whatever query it was one of, also
  when the query was cleared since (`Finder::place`): so a word is found where its first letters were, and
  typing never walks back. Else it is the first line that is in view, all of it, also in the middle of a
  long text: a match above it is one the reader has passed. A line that less than a pixel is missing of is
  in view, and so is one that is higher than the view and all there is in it. After the last match comes
  the first of all, but where there may be others after it nothing is gone to: none is the current one, and
  the reader stays where they are. A match in view already scrolls nothing; any other is centered
  (`Flow::reveal`). `Flow::find` marks and
  goes to the first from here.
- `Flow::find_to` goes to a match by its number and centers it. With `None`, or a number there is no match
  for, none is the current one, nothing scrolls, and there is no place to go on from.
- Next and previous wrap, through the matches that are kept, and center too. While no match is the
  current one they go from the reader's
  place, the first line in view: to the first match from there, and to the one before that.
- Matches are highlighted with the theme's `find_match` and `find_current` colors. From back to front a
  block is painted as: its backgrounds, those of inline code, the ring of the
  [link the keyboard is at](#links-with-the-keyboard) and its ground, the matches, the current one, the
  selection, the text with its underlines. So the current match is seen whole where others overlap it. What
  a frame does for them is about the lines in view, however long the text is and however much was found,
  and nothing is marked where the text of a cell is cut.

## Links with the keyboard

- A link is where its text is (`links::DocLink`): a block and a byte range of its flat text. All that
  is of one link and stands together in a segment is one, whatever its styles, so a link with a bold
  word in it is one place to go to. White space it begins or ends with is not of it, and a link whose
  text is nothing else is none.
- `Flow::step_link(forward)` takes the keyboard to the next link, or to the one before, in document
  order. From no link it begins with the first that is in view, at least in part, going back with the
  last; with none in view, with the nearest beyond it that way. In view is what the link's own lines
  are, not its block. When there is none that way it returns `false`, and the keyboard is at no link.
- The next link is looked for in the text index, block by block up to the first one found. Nothing is
  laid out for that but what a frame shows, and what is around the link that comes into view.
- The link comes into view by the least it takes, with half a line of room around it as far as the view
  has that. One that is in view with its room moves nothing.
- State: the link, or none. It has nothing to do with the selection, and neither changes the other.
  `Flow::leave_link` ends it, `Flow::keyboard_link_target` says where it leads. It stays when something
  else has the keyboard. When that comes back, `Flow::come_back` keeps the link while it is in view, and
  else there is none: the reader has gone on to another place meanwhile. `Flow::come_to_link(forward)`
  goes on to one then, as `step_link` does.
- `Flow::paint` shows it while the view has the keyboard's focus, which its caller says: a ring around
  each of its lines (`Theme::link_ring_width`, `Colors::link_ring`) and a ground in that
  (`Colors::link_ground`), all rings before all grounds. So where two lines of a link touch there is no ring
  between them, and the text is over all of it. Where the page has no room around the text, above its first
  line, the ring is on the ground. Where the text of a table is cut off (see [Known limits](#known-limits)),
  so are the ring and the ground, and the marks of find and of the selection.

## The GPUI element

- `rweb_flow::gpui::init(cx)` binds, in the `DocumentFlow` key context: arrows, page up/down,
  space and shift-space, home/end (and `secondary-up`/`secondary-down`) to scroll;
  `secondary-c` to copy text, `secondary-shift-c` to copy Markdown, `secondary-a` to select
  all, `escape` to clear the selection and the ring of a link; `secondary-g`/`enter` and
  `secondary-shift-g`/`shift-enter` for the next and previous match; `tab` and `shift-tab` for the
  next and previous link, `enter` to follow it and `secondary-enter` to follow it beside the page.
  `secondary` is the command key on macOS.
- A key that does nothing in the view goes on, to whatever else is bound to it or listens. So Tab
  after the last link, and shift-Tab before the first, goes on to the next thing in the window that
  takes the focus. `enter` is for the link the keyboard is at, else for the next match, and without a
  query for what is around the view, as are the other keys for matches; `secondary-enter` is only for a
  link. `escape` goes on where neither anything is selected nor a link has the ring.
- `init` binds each of them once, however often it is called.
- The view is a stop of Tab. A Tab that brings it the focus goes on to the first link in view, and with
  shift to the last, or to the link that had the ring before while that is in view
  (`Flow::come_to_link`). It is scrolled into view, so the reader sees where the keyboard is. Only where
  there is no link that way, as for shift-Tab with every link below the view, the view has the focus
  without a ring, for its other keys, and the next Tab goes on. Where the focus comes back in another way
  the link that had the ring has it still while it is in view, and else the next key begins with what is.
- The link keeps its ring when it is followed, for the page may stay. A key held down follows it once, and
  again only when it is pressed anew. A press of the pointer in the view and `escape` end the ring, and so
  does an embedder that shows another page in the view (`DocumentFlow::leave_link`).
  `DocumentFlow::keyboard_link_target` is for one that shows where it leads.
- Mouse: click, double click (word), triple click (paragraph), shift-click extends; the wheel
  scrolls; the cursor is an I-beam over text and a hand over links.
- Pointer state is one enum, `DragState`: `Idle`, `PressedLink { href, pos, origin }` (a release is
  a click; moving four pixels turns it into a selection from the letter that was pressed, wherever that
  is by then), `Selecting { pointer }` and, for the middle
  button, `PressedMiddle { href }` (a release on the same link is a click; nothing is selected). The
  element captures the pointer while the left button is held. A release is heard only while the
  element is drawn: an embedder that stops drawing it calls `DocumentFlow::end_drag`, which leaves the
  selection as it is, follows no link and ends the autoscroll.
- A link click emits `DocumentFlowEvent::LinkClicked { href, split }`, and so does a link followed with
  the keyboard. The view never navigates: the embedder decides. `split` says that the user wants the
  link beside the page: it was clicked with the middle button or with the secondary key held, or `enter`
  was pressed with that.
- The right button, or `shift-f10` with the focus in the view, emits
  `DocumentFlowEvent::MenuAsked { position, link }`. The view draws no menu: `position` is where one is to
  open in the window (the pointer; for the key, the lower left corner of the link with the ring, else
  below the line the selection was extended to, or at the top of the text in view), and `link` the target
  of the link under the pointer, or for the key of the one with the ring. The selection stays as it is,
  wherever the button was pressed.
- Find: `DocumentFlow::find`, `find_next`, `find_previous`, `clear_find` and the matching
  actions; each emits `DocumentFlowEvent::FindUpdated(FindSummary { matches, current })` for a
  find bar. An embedder whose find goes through more than one document drives it with `mark_find`,
  `find_from_here` and `find_to`: they answer the summary to their caller, ask for a frame only when
  they changed something, and emit nothing.
- Images are never fetched by the view: `image_sources` says which the document shows, and
  `set_images` gives it those the embedder has. Until it has one (`set_image(src, image)`), an
  image is a placeholder box of `theme.image_placeholder_height` with its description; after,
  it is painted at its size (scaled down to the column), and the block's height is updated
  under the anchoring rule.
- Theming: `Theme` is a plain input struct (fonts, sizes, spacing, widths, wrap mode for code,
  and every color); `DocumentFlow::with_theme` and `set_theme`. The second may be called with every frame:
  only another theme asks for one. For another [size of the text](#another-size-of-the-text) it gets the
  theme of the normal size scaled. A drag goes on through that, from the same letter.
- Accessibility: the element has the `Document` role, with one synthetic `Paragraph` node per
  visible block carrying its text, and after that one `Link` node per link of the block that is in
  view, with its text, its target and a click, which follows it as the pointer's does. The link the
  keyboard is at is the document's active descendant: while the view has the focus, a screen reader
  takes that link for what has it.

### One text outside a document

A paragraph or heading of an interactive page is laid out by the same code, without a document:
`text::StyledText` is one text made of runs (their style: plain, strong, emphasis, code, link),
`text::TextFlow` shapes it, breaks its lines and says where each run is on them, keeping what it
laid out, and the GPUI element `gpui::TextView` draws it with the size, font and colour of the
text around it (`gpui::HEADING_SCALE` for a heading's level). Its tab stops and the lines under its links
go with that size, as in a document at another size. Its line height, where it is given as a share of the
size, is a whole number of pixels, as that of the toolkit's own texts is, and one that is given as a length is
not rounded so. The width it takes is a whole number of pixels too, and so is what its lines are broken at,
as in a document. An embedder lays elements over a
run, one per line the run is on: the browser's links. There is no selection in it, and it searches
nothing by itself: `TextView::marks` marks what the embedder found, as byte ranges of the whole text and
the number of the current one, in the colors of a document's matches. The ranges begin in the order they
are in and end in it too, so none lies within another: matches of one query do. The marks are behind
the text and over the backgrounds of inline code and what was laid over the runs, and change nothing of
the layout; a range that goes past the end of the text marks nothing. Of the text and its marks only the
lines in view are painted.

An embedder that scrolls to a part of a text is told where it is. `TextView::on_placed` says before each
frame is painted where its box is in the window. `TextView::on_laid` says which box that is in the layout the
frame asks for, so an embedder can go by a line of it before it places anything: at another size, say, where a
document does that by itself. Both hand over a `LaidText`, which works out the lines in a width when it is
asked, and so not for a text out of view. In the `TextLayout` it answers with, `rects` says where a part of
the text is, `line_below` which line is the first from some height on, and `line_with` between which heights
the line with some byte is.

## Known limits

- Tables: no column or row spans; column widths come from each column's narrowest and widest
  content. Where the longest words do not fit beside each other, those that need the most room are
  broken. A table with too many columns for a few letters in each is cut off at its right side (there is
  no horizontal scrolling). The keyboard goes to the links that are cut away too, where no ring shows, and
  a screen reader is told of them.
- Code blocks wrap softly by default; with `CodeWrap::None` long lines are clipped (there is no
  horizontal scrolling).
- No hyphenation, justification, vertical text, or dictionary line breaking for Southeast Asian
  scripts. Bidi follows UAX #9 levels from the paragraph's first strong character; explicit
  direction controls work, but there is no per-block direction attribute in the model.
- No keyboard caret or keyboard selection extension.
- `HarfRustShaper` has no font fallback: characters missing from the registered fonts show the
  font's missing glyph.
- Estimates are only estimates: the scrollbar thumb and the content height settle as blocks
  are laid out (the anchor keeps the view still while they do).
- The accessibility tree exposes the visible blocks' text and links, not headings, lists or tables as
  their own roles, and does not say where on the screen they are.

## Measurements

From `cargo bench -p rweb-flow` (and `cargo bench -p rweb-flow --features gpui` for
GPUI's text system), on the development machine (Apple silicon, macOS, release build). They
are reported, never asserted.

| Measurement | HarfRust shaper | GPUI (Core Text) | Target |
|---|---|---|---|
| `find_block_at_offset`, 100,000 blocks | 41 to 54 ns | (same code) | < 200 ns |
| `prefix_sum` / point update, 100,000 blocks | 9 to 12 ns / 13 to 34 ns | | |
| Splice that changes the block count (rebuild) | 0.25 ms | | |
| Find, 25,000 words, case-sensitive or ASCII-insensitive | 26 to 32 us | | < 0.5 ms |
| Find, Unicode-insensitive: first query / later | 1.2 to 1.35 ms / 28 to 31 us | | < 0.5 ms |
| Find while typing (refinement), per keystroke | 28 to 33 us | | |
| Cold first screen (index, estimates, visible layout) | 1.9 to 2.1 ms | 32 ms (includes loading the system fonts) | |
| Cold layout of all 449 blocks | 10 to 13 ms | 90 ms | |
| Warm first screen after a width change | 0.21 ms | 0.12 ms | |
| Warm re-layout of all blocks after a width change (no tier-1 miss) | 2.9 to 3.1 ms | 3.7 ms | |
| Steady scroll, 8 px a frame, prepare and paint calls, mean / worst frame | 13 to 15 us / 0.4 to 4.6 ms | 18 us / 2.2 ms | |
| Same, as a share of one core | 0.09% at 60 Hz, 0.18% at 120 Hz | 0.11% / 0.21% | < 8% |
| Shaping cache after scrolling the whole document | 6.5 MiB, no evictions | 6.5 MiB | 16 MiB budget |
| Retained layouts / text index after that | 11 blocks, 6 KiB / 462 KiB | 12 blocks, 7 KiB / 462 KiB | |

The scroll figures cover the view's own work per frame (anchoring, laying out blocks as they
enter, and walking the glyphs and rectangles to paint, about 1,700 to 2,000 items a frame);
they do not include GPUI building its scene or the GPU drawing it. The scroll starts with an
empty cache, so the worst frame is one where a block is shaped for the first time. The
Unicode-insensitive mode lowercases every block's text on its first query (kept afterwards),
which is what misses the target on that first query. The machine was shared with other builds,
so the ranges are from two runs.
