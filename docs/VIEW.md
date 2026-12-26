# The view format

This document describes the view format: a UI tree as bytes, a first frame and then keyed
patches, with events going the other way. It is precise enough to write an encoder or a reader
in another language. The reference implementation is the `rweb-view` crate
(`crates/rweb-view`); its conformance vectors (`crates/rweb-view/vectors/`) are the test every
implementation must pass. Where this document and the crate disagree, that is a bug in one of
them.

**Where rweb uses it.** Interactive pages reach their readers in this format. There is one
producer: the client runtime turns each render of an interactive page into a batch
(`docs/RUNTIME.md`), and `rweb::view` does the same for a page compiled natively, with the same
mapping (section 9), so both give the same bytes. A second implementation of the producer
side, in TypeScript (`sdk/typescript`), writes the same snapshots, patches a Rust reader applies,
the same templates for the rows of lists (section 20), and the same HTML (section 13), for pages
served from Node. There are two readers: the desktop browser
draws the tree its batches build (`docs/BROWSER.md`), and the wasm shell replays each batch it
accepts on the DOM (`docs/WEB.md`). Events go back as bytes too. A page's producer runs in the
reader's own process (a guest module) or on the page's server, whose batches come down and whose
events go up over the network (`docs/PROTOCOL.md`, section 11); either way only bytes cross
between them, and every rule here is the same. The crate has no dependencies and builds for
`wasm32-unknown-unknown`.

Conventions: a reader treats all input as hostile. Every length is checked against the bytes
that remain and against its limit before anything is allocated; every failure is an error with
a byte offset, never a guess and never a partial change.

## 1. Model

A **tree** holds **nodes** by id. A node has an **element** (what it is), **properties** (at
most one value per property), and either ordered **children** or a **text**, as its element
says. Exactly one node is the **root**; after every batch, every node in the tree is reachable
from the root, or the tree is empty.

A **producer** (a server, a page's code) describes its whole UI each time it renders. What
travels is a **batch** of operations:

- a **snapshot** is a batch applied to an empty tree: the first frame;
- a **patch** is a batch applied to the tree the previous batches left.

Rows that are alike need not be sent alike: a batch may declare a **template** and use it for each of
them (section 20). A use is the operations it stands for, and nothing else here is about templates.

Whether a batch is a snapshot or a patch is said by whatever carries it (two entry points in the
crate, `Tree::apply_snapshot` and `Tree::apply_patch`), never by a byte in the batch.

**Events** (a click on a node, what the user typed or chose, a submitted form) go from the
reader back to the producer, in records of the same form. Who owns the value of an input, the
user or the producer, is section 14.

**Node ids** are chosen by the producer: non-zero 32-bit numbers, unique within a page instance,
never reused (a reader detects reuse within one batch, section 5; it cannot remember every id a
page ever removed).

## 2. Bytes

### Integers

Tags, ids, lengths, indexes, element tags and enumerated values are unsigned 32-bit integers in
unsigned LEB128: seven bits per byte, least significant group first, the high bit of each byte
set when another byte follows. Each value has exactly one accepted encoding:

- at most five bytes, and the fifth byte is at most `0x0f` (no bits past 32, no continuation);
- the shortest form: an integer of more than one byte does not end in `0x00`.

`0x80 0x00` (zero in two bytes) is `overlong_integer`; `0xff 0xff 0xff 0xff 0x1f` is
`integer_too_large`.

### Records

A batch is a sequence of **records**, to the end of the bytes:

```
tag      integer
length   integer      at most the bytes left
payload  length bytes
```

The lowest bit of a record tag says what a reader that does not know the tag does: **odd: skip
the record; even: refuse the batch** (`unknown_record`, at the record's tag). The same holds for
property tags inside an operation. Element tags have no such bit: an unknown element is kept
(section 6).

An empty batch is valid: as a patch it changes nothing; as a snapshot it is the empty tree.

### Operations

All of today's operations must be understood (even tags). Their payloads:

| Tag | Operation | Payload |
|---|---|---|
| 2 | `create` | `id`, `element`, `fallback` (0 for none) |
| 4 | `set` | `id`, then property records (below) in strictly ascending tag order |
| 6 | `clear` | `id`, then property tags (integers) in strictly ascending order |
| 8 | `text` | `id`, then the text: UTF-8, to the end of the payload |
| 10 | `insert` | `parent`, `index`, `child` |
| 12 | `remove` | `id` |
| 14 | `root` | `id` |
| 16 | `template` | `id`, `holes`, then its nodes (section 20) |
| 18 | `use_template` | `template`, `first`, where it goes, then its values (section 20) |

Ids are never 0 (`zero_id`) and an element tag is never 0 (`zero_element`). A payload of fixed
shape (`create`, `insert`, `remove`, `root`) that has bytes after its last field is
`trailing_bytes`. A `set` or `clear` with no properties is valid and changes nothing.

Commands (records a page sends to ask the browser for something) share the operations' tag
space. They travel only inside a guest page's output, as requests (`docs/GUEST.md`), never in
a batch: a batch holding one is refused like any unknown record. Every command tag is odd, so
a host that does not know a command answers it as unsupported rather than refusing the page.
The vocabulary (section 12) lists each with its payload, the capability it needs and its
answer; the `outcome` values say how a request ended.

### Property records and values

Inside `set`, each property is a record: `tag`, `length`, `value`. Tags ascend strictly within
one operation (`properties_out_of_order`, which also catches a property given twice). A value's
bytes, by its property's type:

| Type | Value bytes |
|---|---|
| `bool` | one byte, `0x00` (false) or `0x01` (true) |
| `length` | five bytes: the unit (one byte, a value of the `unit` enum), then the number as an IEEE 754 binary32, little-endian. The number is finite, not negative, and not negative zero, for every unit. |
| `color` | four bytes: red, green, blue, alpha (255 is opaque) |
| `string` | UTF-8, the whole value, at most `max_value_bytes` |
| `url` | UTF-8, the whole value, at most `max_url_bytes`: a URL as section 15 says |
| `enum:<name>` | an integer: the number of a value of that enum, the whole value |
| `count` | an integer, the whole value |

A value that does not have its type's shape is `bad_value` (at the value's first byte): a bool
byte of 2, a length of four bytes, a NaN, negative or negative-zero number, a color of three
bytes. An enumerated value or a count with bytes after its integer is `trailing_bytes`. A URL
that is not one a page may lead to or load is `bad_url`, at the value's first byte: there is no
later check that could be missed.

A value that has its type's shape but names an enumerated value or a unit this reader does not
know (from a later vocabulary) is not an error: the reader **clears** the property on that node,
as it would for any value it cannot represent.

### Events

An event sequence is a sequence of records, as a batch is. Each payload starts with the node's
id, or for a `timer`, which is about no node, with the timer's number (not 0 either); what follows
depends on the event:

| Tag | Event | After that integer |
|---|---|---|
| 1 | `click` | nothing |
| 3 | `value` | the edit count (an integer), then the value: UTF-8, to the end of the payload |
| 5 | `change` | the edit count (an integer), then the new state (below) |
| 7 | `submit` | the number of fields (an integer), then each field: the control's node id (an integer), its name (its length, then UTF-8), its edit count (an integer) and its state |
| 17 | `viewport` | the first and the last row (two integers), counted from 0, both included |
| 25 | `timer` | nothing |

A control's **state** is one byte, and for two of them a string (its length as an integer, then
UTF-8):

| Byte | State | Then |
|---|---|---|
| 0 | off (a checkbox or switch) | nothing |
| 1 | on | nothing |
| 2 | a text input's text | the text |
| 3 | an option chosen (a radio group or select) | the option's `value` |
| 4 | no option chosen | nothing |

Any other byte is `bad_state`. Sections 14 and 16 say when each event is sent and what the counts
mean, `docs/GUEST.md`, section 4, when a `timer` is, and `docs/GUEST.md`, section 2, which of them a page does not take. An unknown event with an
odd tag is kept as unknown (its node and the rest of its payload) for the receiver to ignore; an
unknown even tag is `unknown_record`. The batch limits on bytes and records apply.

## 3. Applying a batch

A batch is applied whole or not at all.

1. The bytes are decoded whole, with the limits on batch bytes, records, text and value sizes
   (section 4), and every use of a template is written out as the operations it stands for
   (section 20). An error in either refuses the batch before anything changes.
2. The operations are applied in order, each checked against the tree as the earlier operations
   of the same batch left it. A failure undoes the whole batch.
3. The result is checked. A failure undoes the whole batch.

A refused patch leaves the tree exactly as it was. A refused snapshot leaves the previous tree
in place (a reader shows its last good frame).

What each operation requires, checked in the order given (the error code, at the offset of the
operation's record, or of the use's that stands for it):

- `create`: the id is not in the tree (`id_in_use`) and was not removed earlier in the same
  batch (`id_reused`, which also covers an id created and removed in that batch). The new
  node has no parent, no properties, no children and an empty text; it must be attached (or
  removed) before the batch ends.
- `set`, `clear`: the node exists (`no_such_node`). Known properties are set or cleared;
  skippable unknown ones are ignored. A URL is at most `max_url_bytes` (`url_too_long`); a
  `heading_level` is 1 to 6, an `image_width` or `image_height` 1 to `max_image_side`, a
  `total_rows` 0 to `max_total_rows`, a `row_height` 1 to `max_row_height`, an opacity of a state
  0 to 100, and a `quiet_time` at most the vocabulary's bound (section 12) (`out_of_range`). A
  `shortcut` is a key a page may bind, written the one way section 17 says (`bad_shortcut`).
- `text`: the node holds text (`not_text`); the text is at most `max_text_bytes`, and at most
  `max_input_bytes` on a text input (`input_too_long`).
- `insert`: the parent exists and holds children (`not_container`); the child exists, is not
  the root (`root_as_child`) and is neither the parent nor one of its ancestors (`cycle`); the
  parent has fewer than `max_depth` ancestors (`too_deep`). The child is first taken out of its
  current parent, if it has one; then `index` is at most the parent's number of children
  (`index_out_of_range`) and the child is inserted before the child at `index` (at the end when
  `index` equals the count).
- `remove`: the node exists. It and its whole subtree leave the tree. If it was the root, the
  tree has no root until a `root` operation.
- `root`: the node exists and has no parent (`has_parent`). It becomes the root; the previous
  root, if another node, is left without a parent and must be attached or removed before the
  batch ends.
- an unknown record with an odd tag: ignored.

After the last operation, in this order (at the offset equal to the batch's length):

1. every node is reachable from the root (`unattached`, naming the smallest such id);
2. the tree holds at most `max_nodes` nodes (`too_many_nodes`);
3. it holds at most `max_tree_bytes` bytes of text and string values (`tree_too_large`);
4. it draws at most `max_images` images (`too_many_images`);
5. controls are where they may be (`misplaced`, naming the node): an `option` is a child of a
   `select` or `radio_group`, and those hold nothing else; no `form` is inside another; no
   button, disclosure or control is inside a `button`, `disclosure`, `checkbox` or `switch`, whose
   children are its label;
6. a `select` or `radio_group` holds at most `max_options` options (`too_many_options`);
7. the controls of a form that have a `name` have different ones (`duplicate_name`) and are at
   most `max_form_controls` (`too_many_controls`);
8. text and links are where they may be (`misplaced`, naming the node): a `strong`, `emphasis`,
   `code`, `struck` or `link` is a child of a `paragraph` or `heading`, and those hold nothing else but
   `text`; no form, button, disclosure, control, link or `clickable` box is inside a `link_box`;
   no link is inside a `button`, `disclosure`, `checkbox` or `switch`; and no `dialog`, `popover`
   or `menu` is inside any of these or a `link_box`;
9. a node has what its element cannot do without (`missing_property`, naming both): a `link` or
   `link_box` its `href`, a `heading` its `heading_level`, an `image` its `src`, `image_width`
   and `image_height`, a `list` its `total_rows` and `row_height`, a `row` its `row_index`, a
   `disclosure` its `toggles`;
10. a `paragraph` or `heading` has at most `max_runs` children (`too_many_runs`);
11. long lists hold what they may. A `row` or `list_rest` is a child of a `list` (`misplaced`),
    and a list is inside at most `max_list_depth` lists, itself counted (`list_too_deep`). Then
    each list: its `total_rows` times its `row_height` is at most `max_list_height`
    (`list_too_high`); it holds nothing but rows and, after them, at most one `list_rest`
    (`misplaced`), at most `max_list_rows` rows (`too_many_rows`), each with an index below its
    `total_rows` (`row_outside`) and above the row's before it (`row_order`: no two rows have one
    index); and one that does not hold all its rows has a `list_rest` (`missing_rest`);
12. the blocks of a text hold what they may (section 19). Node by node: an `item` is a child of an
    `item_list`, a `table_row` of a `table` and a `table_cell` of a `table_row`, and those hold
    nothing else; a `rule` holds nothing; inside an `article` is only what is read (`misplaced` for
    each of these); and no more than `max_block_depth` quotes, item lists, tables and figures are
    inside one another (`blocks_too_deep`). Then each table and row: a table holds at most
    `max_table_rows` rows (`too_many_table_rows`), of which only the first may be a `header_row`
    (`misplaced`), and a row at most `max_table_columns` cells (`too_many_columns`);
13. no node is deeper than `max_depth` levels, the root being level 1 (`too_deep`);
14. each `disclosure` toggles a node it can (`bad_toggle`, naming the first in document order that
    does not): its `toggles` is the `key` of exactly one node, which has a box of its own (it is no
    `text`, run of text or `option`), is neither the disclosure nor around it, and is no other
    disclosure's;
15. each `dialog`, `popover` and `menu` is one it can be (`bad_overlay`, naming the first in
    document order that is not), as section 18 says: a disclosure toggles it; the `anchor` of a
    popover or menu, if it has one, is the `key` of exactly one node, which has a box of its own and
    is neither the popover nor in it; the popover or menu and its disclosure are in the same
    `dialog`, or both in none; and a menu holds only what may be in one, and is opened from no menu
    that is itself opened from a menu;
16. the page has at most `max_open_overlays` of them open (`too_many_open`): those whose disclosure
    it wrote as `checked`.

An element a reader does not know counts as the element it draws instead (section 6). Checks 8
to 10 are made node by node.

A reader that keeps the user's side of the controls also refuses a batch whose write to a
control is based on an edit count its producer cannot have (`edits_backwards`, `edits_ahead`,
at the operation that carries the count): section 14.

A batch may exceed the node bound, and hold a list's rows out of order or twice, in the middle
(create, then remove) as long as it holds at the end.

Cost: an `insert` walks up from the parent (at most `max_depth` steps), and it and a `remove` go
over the children beside the one they move, but not for every operation of a batch that moves many: a
reader then keeps the children it moves in blocks, so that a batch costs what its operations are and
what it touches once, and not its operations times their siblings. The depth check at the end visits the subtrees the batch inserted or made
root, or the whole tree when that is cheaper; the checks on controls visit the same subtrees and
the forms and lists around them, and those on text and links, on long lists and on blocks the same
subtrees and the nodes a `set`, `clear`, `insert` or `remove` could have broken. Nothing recurses on the
input's depth, and nothing is counted up to, or allocated by, a number a list declares.

## 4. Limits

Limits are always on. One `Limits` value is passed to every decode, apply and render:

| Limit | Default | Bounds |
|---|---|---|
| `max_depth` | 128 | levels of the tree (the root is 1, and a text node is a level) |
| `max_nodes` | 20,000 | nodes in the tree |
| `max_text_bytes` | 1 MiB | the text of one text node |
| `max_value_bytes` | 16 KiB | one string value |
| `max_tree_bytes` | 16 MiB | all text and string values in the tree |
| `max_ops` | 131,072 | records in one batch (or event sequence) |
| `max_batch_bytes` | 16 MiB | bytes of one batch (the protocol's frame cap) |
| `max_input_bytes` | 64 KiB | a text input's value: written by the producer, typed by the user, or in an event |
| `max_options` | 1,024 | options of one select or radio group |
| `max_form_controls` | 1,024 | named controls of one form, and fields of one submit |
| `max_submit_bytes` | 1 MiB | the payload of one submit event |
| `max_runs` | 1,024 | the runs of one paragraph or heading |
| `max_url_bytes` | 8 KiB | one URL (as long as the browser follows) |
| `max_image_side` | 8,192 | the pixels of an image's width, and of its height |
| `max_images` | 256 | images in the tree |
| `max_state_styles` | 8,192 | styles of states (section 17) in the tree |
| `max_disclosures` | 1,024 | disclosures in the tree |
| `max_open_overlays` | 8 | dialogs, popovers and menus open at once (section 18), as the page writes it and as the user opens them |
| `max_shortcuts` | 256 | keys the tree binds |
| `max_list_rows` | 1,000 | rows a list holds at once, and the most a `viewport` event can ask for |
| `max_total_rows` | 1,000,000 | rows a list says it has |
| `max_row_height` | 8,192 | the pixels a list says a row is high |
| `max_list_height` | 8,388,608 | the pixels of a list: its rows times the height it says they have |
| `max_list_depth` | 2 | lists inside one another |
| `max_block_depth` | 32 | quotes, item lists, tables and figures inside one another |
| `max_table_rows` | 4,096 | rows of one table, its header counted |
| `max_table_columns` | 128 | cells of one table's row |
| `max_templates` | 64 | templates of the tree (section 20) |
| `max_template_bytes` | 64 KiB | the payload of the record that declares a template |
| `max_template_nodes` | 64 | nodes of one template |
| `max_template_holes` | 64 | holes of one template, and values of one use |
| `max_hole_bytes` | 64 KiB | one string or URL that fills a hole |

The depth and node defaults are the bounds on an interactive page in the browser and the wasm
shell: a text node counts as a level and as a node, and a failure shown in place is two nodes (a
box and its text). A bound is exact: a batch that reaches it is accepted, one past it is
refused. A producer of today's surface checks the depth and node bounds while it converts its
own tree (`style::Budget`), so a page past them is refused before any batch is made. What uses of
templates write out counts in `max_ops` and `max_batch_bytes` as if it had been sent.

A **content page** (section 19) is read with the same limits but two, `Limits::CONTENT`: it may have
100,000 nodes, since a reader lays out only what of a long text is near the window, and no template
(`max_templates` is 0).

## 5. Errors

Every refusal is an error code and a byte offset into the batch:

| Code | Offset |
|---|---|
| `unexpected_end` | where the missing byte would be |
| `overlong_integer`, `integer_too_large`, `zero_id`, `zero_element` | the integer's first byte |
| `length_past_end` | the record length's first byte |
| `trailing_bytes` | the first byte left over |
| `invalid_utf8`, `bad_value`, `bad_url`, `text_too_long`, `value_too_long`, `url_too_long`, `bad_state` | the first byte of the text, value or state; for one that is too long and fills a hole, the record of the use |
| `unknown_record` | the record's tag |
| `unknown_property`, `properties_out_of_order` | the property's tag |
| `batch_too_large` | 0; when it is so with its uses of templates written out, the record that passes the limit |
| `too_many_ops` | the first record past the limit, or the use that passes it |
| `id_in_use`, `id_reused`, `no_such_node`, `not_text`, `not_container`, `cycle`, `root_as_child`, `has_parent`, `index_out_of_range`, `too_deep` (on insert) | the operation's record |
| `input_too_long` | the operation's record; in an event, the value's first byte |
| `out_of_range`, `bad_shortcut` | the operation's record |
| `edits_backwards`, `edits_ahead` | the record of the operation that carries the count |
| `submit_too_large` | the event's record |
| `bad_template` | the depth, or the number of the hole, that cannot be there; the payload's end for a template of no nodes or with a hole no node has |
| `hole_out_of_range` | the number of the hole |
| `too_many_holes` | how many holes the template says it has; in a use, the first value past the limit |
| `too_many_template_nodes` | the length of the first node past the limit |
| `bad_hole_value` | the value's type when there is no such type, else the first byte after it (a URL's own first byte) |
| `hole_too_long` | the first byte of the string or URL |
| `template_too_large`, `template_exists`, `too_many_templates`, `no_such_template`, `hole_count`, `hole_mistyped`, and `integer_too_large` for ids past the last | the record of the template or the use |
| `unattached`, `too_many_nodes`, `tree_too_large`, `too_many_images`, `too_many_state_styles`, `too_many_disclosures`, `too_many_shortcuts`, `misplaced`, `too_many_options`, `duplicate_name`, `too_many_controls`, `missing_property`, `too_many_runs`, `list_too_deep`, `list_too_high`, `too_many_rows`, `row_outside`, `row_order`, `missing_rest`, `blocks_too_deep`, `too_many_table_rows`, `too_many_columns`, `too_deep` (at the end), `bad_toggle`, `bad_overlay`, `too_many_open` | the batch's length (`too_many_controls` in a submit event: its number of fields) |

## 6. What a reader does with what it does not know

- An **unknown record** or **property** is skipped when its tag is odd and refuses the batch
  when it is even. A reader that applies the batch keeps nothing of a property it skips in a `set`,
  in a `clear` or in what a use of a template writes out, so how many there may be has no limit of
  its own: they count in `max_batch_bytes`, and records in `max_ops` too, as all that is sent does,
  and as all that a use writes out. A template keeps such properties for as long as it lasts, since
  each use counts them: as many as its size (`max_template_bytes`) has room for.
- A **known property with an unknown value** (an enumerated value or a unit from a later
  vocabulary) clears that property.
- An **unknown element** is kept as a node of unknown kind with its declared fallback element.
  A renderer draws the fallback element if it knows it, and otherwise draws the node's children.
  The node holds what its fallback holds (text for a `text` fallback), or children when the
  fallback is unknown too. A known element ignores its fallback.

Every element added after the first level **declares** a fallback in the vocabulary (section 12)
that holds the same kind of content, and a producer always sends it, so an older reader shows a
form as boxes and text: each control's label, each text input's value and each option, without
a way to change them. It shows a paragraph or heading as a box with each run's words, a link as
its words, an image as its alternative text, a box that is a link as a box, and a disclosure as a
box around its label, with what it toggles in sight: everything there is to read, with nothing to
press. It shows a scroll container as a box with all that is in it, and a long list as the rows it
holds, then how many there are in all and the link to them: not all of them, and it says so
(section 16). It shows a dialog, popover or menu as a box where it is in the page: shown and hidden by
its disclosure, for a reader that knows those, and always in sight for one that does not.
It shows an article as boxes one inside another with every word in its order: an item, a quote and a
table's cell as a box with its text, a table as its rows' boxes, a code block as a text, a picture as
its alternative text and a rule as an empty box. The bullets, the numbers and the columns are not
there, and the white space of a code block is a text's.

## 7. One tree, one encoding

The **snapshot** of a tree is its one encoding. For each node in document order (a parent
before its children, children in order):

1. `create` with its id, element and fallback (for a known element, the one its vocabulary
   entry declares, 0 when it declares none);
2. `set` with all its properties in tag order, if it has any;
3. `text` with its text, if it is a text node and the text is not empty;
4. `root` for the root, or `insert` under its parent at its index.

Every operation is written in its shortest form; nothing else varies. The templates a batch declared
are no part of the tree, and its snapshot has none.

## 8. Producing batches

A producer written in Rust (the crate's `Producer`) is given a description of the whole tree
each render (`Desc`: element, properties, children or text, no ids) and keeps the tree its last
batch left (exactly what a reader that applied every batch holds).

- **The first render** (or the first after a failed first render) is a snapshot. Ids are given
  in document order from 1, so two producers that start empty give the same first frame for the
  same description: a server and a client agree on ids that way.
- **Later renders** are patches. A new node gets the next id; ids are never reused.
- **Matching.** A described node is the same node as one of the last tree, keeping its id, when
  both have the same element and the same `key` property (the author's id) or both have none:
  - the root against the root;
  - a keyed child against the first unmatched old sibling with the same key and element;
  - the k-th child without a key against the k-th old sibling without a key, when the elements
    match.

  Nodes are matched among siblings only: a node moved to another parent is a new node.
- **The patch.** If the root does not match, the old root is removed and the new tree is created
  as in a snapshot. Otherwise each matched node, in document order of the new tree, gets: `set`
  with its changed and new properties, `clear` with the properties it lost, `text` if its text
  changed; then its children are arranged: `remove` for each unmatched old child (in old order);
  then, for each new child in order, a new child is created as in a snapshot and inserted at its
  index, and a matched child is moved (`insert` just after the previous child) unless it is in
  the longest run of matched children that kept their old relative order. Then its matched
  children, in order, the same way.
- An unchanged description gives an empty patch.
- **What the reader reports.** `Producer::saw` takes the state of a control and its edit count
  from a `value`, `change` or `submit` event (section 14) into the last tree. The next render is
  matched against that: a description that keeps the user's value changes nothing, and one that
  differs writes the difference, based on the count just taken. The next batch starts with
  what was taken (the control's state, then its `edits`), so the reader's tree stays the
  producer's. The `edits` property is the
  producer's own to keep; a description does not set it. A report no newer than the last is
  ignored. One the page has no handler for never reaches the producer: the page goes on describing
  the value it had, and a write of that, based on the count just taken, would take back what the
  user did.
- **Rows of long lists** go shorter to a reader that knows templates: `Producer::for_level` is told
  the vocabulary level of the reader, and from 7 on sends rows that are alike as uses of templates
  (section 20). Written out, every batch is the one described here, operation for operation and id
  for id. `Producer::new` sends no templates, to any reader; it can be told the level later, before the
  first batch that creates a row (`Producer::shorten_rows`), which is the same. The TypeScript producer
  is told the level the same way (`new Producer(limits, level)`).
- A render that would break a limit or a rule fails with nothing changed; the ids it would have
  used stay free.
- **Resync.** A reader that refused a batch no longer follows the producer. `Producer::resync`
  makes the next render a snapshot of the whole tree (`Tree::snapshot_ops` of the tree that
  render leaves). The render is matched as usual first, so a node that stays keeps its id, and a
  reader still showing an older frame can name it in an event.
- Applying a batch returns what it did (`Applied`): the operations, a use of a template as those it
  stands for, and every node its `remove` operations took out (each with the subtree it had when it went), for a reader that mirrors
  the tree elsewhere, such as a DOM.
- A `Desc` drops without recursing, however deep it is.

Producers in other languages need not produce the same patches: a reader accepts any valid
batch. They must produce the same snapshot for the same tree (section 7), its uses of templates
written out.

## 9. Today's elements and styles

The vocabulary covers what interactive pages build today with the SDK's `rweb::ui`
(`docs/RUNTIME.md`): `div`, `h_flex` and `v_flex` are all a `box`; text is a `text` node; the controls (`form`,
`button`, `text_input`, `text_area`, `checkbox`, `switch`, `radio_group`, `select` and their
options) are the elements of those names, with the properties their methods name, and take the
same styles. So are `paragraph`, `heading`, `image` and `link_box`, which take them too, the
runs `strong`, `emphasis`, `code` and `link`, which take none (section 15), and `scroll`, `list`,
`row` and `list_rest` (section 16). The blocks of a text (section 19) are not made by `rweb::ui` but
from a document.
`style::box_props(kind, styles)` turns a node's kind and its style calls, as the SDK records
them (`p_2`, `bg(#ff0000)`), into
properties carrying exactly what the browser computes from the same record: a later call wins,
`flex` after `flex_col` keeps the column, a malformed color keeps the earlier one, unknown or
malformed calls are left out, and a property is set only when it differs from its default.

| Kind or call | Properties |
|---|---|
| `h_flex` | `flow=row align=center` |
| `v_flex` | `flow=column` |
| `p_1`, `p_2`, `p_4` | the four `padding_*` at 4, 8, 16 px |
| `px_2` | `padding_right`, `padding_left` at 8 px |
| `py_1` | `padding_top`, `padding_bottom` at 4 px |
| `gap_1`, `gap_2`, `gap_4` | `gap` at 4, 8, 16 px |
| `flex`, `flex_row` | `flow=row` (`flex` keeps a column) |
| `flex_col` | `flow=column` |
| `flex_1` | `grow=true` |
| `size_full`, `w_full`, `h_full` | `full_width=true`, `full_height=true` |
| `items_center` | `align=center` |
| `justify_between`, `justify_center` | `justify=between`, `justify=center` |
| `text_sm`, `text_lg`, `text_xl` | `text_size` at 14, 18, 20 px |
| `font_bold` | `bold=true` |
| `border_1` | `border_width` at 1 px |
| `rounded_md` | `corner_radius` at 6 px |
| `cursor_pointer` | `cursor=pointer` |
| `bg(c)`, `text_color(c)`, `border_color(c)` | `background`, `text_color`, `border_color`; `c` is `#rgb`, `#rrggbb`, `#rrggbbaa` or a whole number `0xRRGGBB` |

The other properties carry the rest of a node: `key` (the author's `.id(..)`), `label`
(`.aria_label(..)`), `clickable` (a click handler) and `role` (`button` for something clickable,
`alert` for a failure shown in place). `style::element_props(kind, styles, key, label,
clickable)` gives all of a node's properties, and `style::failure(message)` the description of
a failure in place: a box with the `alert` role around its text. A box or button with a click
handler is `clickable` with the `button` role whether or not it has a key; on any other element the
handler is none (section 14). Every producer of today's surface uses these, so they agree on the
bytes.

## 10. Text forms

The crate reads and writes operations as lines of text (`Op`'s `Display`, `Op::parse`,
`parse_ops`) and prints a tree's canonical dump (`Tree::dump`). The conformance vectors are
written in them.

Values: `true` and `false`; a length as its number (the shortest decimal that reads back as the
same binary32, written out in full, never with an exponent: `0.000001px`, not `1e-6px`)
followed by its unit name, `8px`, `0.5px`; a count in decimal; a color as `#rrggbbaa` in
lowercase; a string or URL in double quotes with `\"`, `\\`, `\n`, `\r`, `\t` and `\u{hex}` for
other control characters; an enumerated value by name; raw bytes as `x"0aff"`. An element or
property this crate does not know is written `?tag`.

Operations, one per line:

```
create 1 box
create 9 ?40 fallback=box
set 1 key="list" flow=column gap=4px ?1001=x"00"
clear 1 gap ?1001
text 2 "hello"
insert 1 0 2
remove 3
root 1
?33 x"0102"
template 1 2 0:row fallback=box gap=4px row_index=$1 1:text $2 bold=true
use_template 1 7 3 0 12 "Order 12"
use_template 1 9 root 12 "Order 12"
```

A `template` has its id, how many holes it has, then each node: its depth, `:` and its element, its
text and its properties; `$1` is hole 1, wherever a value may be. A `use_template` has the template,
the first node's id, where that goes (its parent and index, or `root`), then the values, each as its
type is written above, but a URL as `url:"/a"`, an enumerated value by its number, `enum:1`, and a
length in a unit this crate does not know by its bytes, `length:x"0900000041"`.

A dump has one line per node in document order, indented two spaces per level: the id, the
element (with ` fallback=` when it has one, declared or sent), the properties as `name=value` in tag order,
and for a text node its text, quoted. The empty tree is the empty string.

```
1 box key="list" flow=column gap=4px
  2 text "first"
  3 box key="row" flow=row
    4 text "second"
```

## 11. Conformance vectors

`crates/rweb-view/vectors/*.json`. Each file has an `about` and a list of `steps`, applied in
order to one tree that starts empty. A step has:

- `name`, and `kind`: `snapshot` or `patch`;
- either `records`, a list of `[text, hex]` pairs (an operation in the text form and its
  record's bytes; the batch is the records' bytes in order), or `bytes`, the whole batch in hex
  (for refused input that no operation can express, or that would fill pages as text);
- `canonical: true` when the batch is the tree's one encoding (section 7);
- `error`, when the batch is refused: `offset` and `code`;
- `produced: true` when the batch is what the rule of section 20 makes of the page in `dump`, for a
  reader of level 7;
- `dump`: the tree's dump after the step, as lines (unchanged by a refused step).

`05-events.json` and `08-control-events.json` list events with their bytes, `07-controls.json`
has a form with every control and the structures a reader refuses, and `10-text-and-links.json` a
page of text, links and an image and what is refused of those. `11-scroll-and-lists.json` has
scroll containers and a long list whose rows come and go, with what is refused of those, and
`12-viewport-events.json` its event. `13-behaviours.json` has a page of what the browser carries
out by itself (section 17), what is refused of it, and the same page as a reader sees it that does
not know the level. `14-overlays.json` has the same of dialogs, popovers and menus (section 18),
`15-timer-events.json` the event of a timer, and `16-article.json` the same of an article (section
19). `17-templates.json` has pages whose rows are uses of templates, and what is refused of those
(section 20); a producer that writes none has no use for it. `18-rows.json` has pages of rows that are
alike and rows that are not, one after the other, as a producer that follows the rule there sends them:
any that does writes those bytes. `06-guest.json` lists each command as a request
record, each response record and each input record of the guest contract with its bytes (`docs/GUEST.md`, section 7), and
`09-answers.json` the answers of a server that drives a page (`docs/PROTOCOL.md`, section 11.3).
An encoder must turn each record's text into its bytes, and each canonical step's tree into
exactly the step's bytes; a reader must turn each step's bytes into its dump or its error.

## 12. The vocabulary and how it grows

`crates/rweb-view/vocabulary.json` is the one definition of every operation, element,
property, enumerated value, event and command: name, tag (or value number), type, the
vocabulary level it appeared in, and a description. Tags are only ever added:

- `crates/rweb-view/assigned-tags.txt` records every tag ever assigned (kind, name, number,
  type). A test fails unless every recorded tag still exists in the vocabulary with the same
  number and type and every vocabulary tag is recorded, so a tag cannot be reused, renumbered,
  retyped or removed.
- The Rust tables (`crates/rweb-view/src/vocab.rs`) and the section below are generated from
  the vocabulary file; a test fails when either is stale. Run
  `RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vocabulary` after a change.
- New entries carry the next level, and a new element declares its `fallback`: an element of an
  earlier level, with none of its own, that holds the same content. A new property whose absence a reader may ignore gets an
  odd tag; one a reader must understand gets an even tag. A guest page is told the level its
  reader understands in its start record (`docs/GUEST.md`), and a server the level a client
  understands in the `Accept` of a page's `GET` (`docs/PROTOCOL.md`, section 1). What has a fallback
  is sent to every reader; what has none, only to one that is known to read its level.
- `needed_level` in the file, `vocab::NEEDED_LEVEL` in the crate, is the highest level of what is sent to
  every reader: 6, since only templates (section 20) came later. It is what a guest module says it
  needs (`docs/GUEST.md`, section 10). A test fails when an entry that is sent to every reader is of a
  later level, and another when a producer sends templates to a reader that did not say it reads them.

<!-- vocabulary: generated from crates/rweb-view/vocabulary.json -->

Vocabulary level 7.

A `url` value holds ASCII letters, ASCII digits and `-._~:/?#[]@!$&'()*+,;=%`, and no other character; one that names a scheme names `http`, `https`, `mailto`.

Operations (record tags of a batch):

| Tag | Name | Payload | Level | Meaning |
|---|---|---|---|---|
| 2 | `create` | id element fallback | 1 | Creates a detached node: its id, its element tag and a fallback element tag (0 for none). |
| 4 | `set` | id properties | 1 | Sets properties of a node: its id, then property records in ascending tag order. |
| 6 | `clear` | id tags | 1 | Clears properties of a node: its id, then property tags in ascending order. |
| 8 | `text` | id string | 1 | Sets the text of a text node: its id, then the text (the rest of the payload). |
| 10 | `insert` | parent index child | 1 | Inserts a node as a child at an index, moving it if it already has a parent. |
| 12 | `remove` | id | 1 | Removes a node and its whole subtree. |
| 14 | `root` | id | 1 | Makes a node without a parent the root. |
| 16 | `template` | id holes nodes | 7 | Declares a template, a subtree with numbered holes for what differs from use to use: its id, how many holes it has, then its nodes in document order (docs/VIEW.md, section 20). It draws nothing by itself. |
| 18 | `use_template` | template first attach values | 7 | Creates the nodes of a template, with ids counted up from the first, and attaches them: the template's id, the first node's id, where it goes, then a value for each hole. |

Commands (requests a guest page makes, `docs/GUEST.md`; they share the operations' tag space, and a host that does not know one answers it as unsupported):

| Tag | Name | Payload | Capability | Level | Meaning |
|---|---|---|---|---|---|
| 15 | `call` | name schema body | none | 2 | Calls a server function of the page's app on the page's own origin: its name (a string), the schema hash the guest was built with (8 bytes, little-endian), then the argument bytes (the rest). Answered with the function's response body. |
| 17 | `origin_get` | string | `OriginHttp` | 2 | A GET of a path on the page's own origin (the rest of the payload). Answered with the body as UTF-8 text. |
| 19 | `store_get` | string | `OriginKvStore` | 2 | Reads a key of the origin's key-value store (the rest of the payload). Answered with 0 (absent) or 1 followed by the value. |
| 21 | `store_set` | key string | `OriginKvStore` | 2 | Sets a key of the origin's key-value store: the key (a string), then the value (the rest). Answered with an empty body. |
| 23 | `store_remove` | string | `OriginKvStore` | 2 | Removes a key of the origin's key-value store (the rest of the payload). Answered with an empty body. |
| 25 | `navigate` | string | `Navigator` | 2 | Asks the browser to navigate the tab to a target (the rest of the payload): a path on the page's origin or an https URL. Answered with an empty body once the request is queued. |
| 27 | `clipboard_read` | none | `ClipboardRead` | 2 | Reads the clipboard's text, behind the user's permission. Answered with the text. |
| 29 | `clipboard_write` | string | `ClipboardWrite` | 2 | Puts text (the rest of the payload) on the clipboard, behind the user's permission. Answered with an empty body. |
| 31 | `pick_file` | none | `FilePickerRead` | 2 | Lets the user pick a file, behind the user's permission. Answered with 0 (cancelled) or 1, the file's name (a string) and its text (the rest). |
| 33 | `cross_origin_get` | string | `CrossOriginHttp` | 2 | A GET of an URL on another origin (the rest of the payload), behind the user's permission for that origin; no cookies go or are kept. Answered with the body as UTF-8 text. |
| 47 | `start_timer` | ms repeats | none | 6 | Asks to be called again after a time: the milliseconds (an integer; fewer than 100 count as 100), then 0 for once or 1 for every time as many pass (a byte). Each time is a timer event. Answered with an empty body when the timer is done: after its one event, or once it is stopped. |
| 49 | `stop_timer` | timer | none | 6 | Stops a timer: the number of the request that started it (an integer). No event of it comes after. Answered with an empty body, also when it was done already. |

Elements:

| Tag | Name | Content | Fallback | Level | Meaning |
|---|---|---|---|---|---|
| 1 | `box` | children | none | 1 | A box: lays out its children in its flow. |
| 2 | `text` | text | none | 1 | A string, drawn as text (never markup). |
| 3 | `form` | children | `box` | 3 | A form: groups the controls under it; a submitting button in it, or Enter in one of its single-line inputs, sends its submit event. |
| 4 | `button` | children | `box` | 3 | A button around its label: sends a click when clickable, or its form's submit when it submits; neither while disabled or pending. |
| 5 | `text_input` | text | `text` | 3 | A single-line text input; its text is the value the producer writes (rule of ownership: docs/VIEW.md, section 14). |
| 6 | `text_area` | text | `text` | 3 | A multi-line text input; its text is the value the producer writes. |
| 7 | `checkbox` | children | `box` | 3 | A checkbox with its label (the children); its state is `checked`. |
| 8 | `switch` | children | `box` | 3 | An on and off switch with its label (the children); its state is `checked`. |
| 9 | `radio_group` | children | `box` | 3 | A group of radio choices: its children are options, its state the `value` of the one chosen. |
| 10 | `select` | children | `box` | 3 | A choice of one option out of a list: its children are options, its state the `value` of the one chosen. |
| 11 | `option` | text | `text` | 3 | One choice of a select or radio group: its text is its label, its `value` what a change and a submit carry. |
| 12 | `paragraph` | children | `box` | 4 | A paragraph: its children are inline runs (`text`, `strong`, `emphasis`, `code`, `link`), which flow and wrap as one text. |
| 13 | `heading` | children | `box` | 4 | A heading of the level its `heading_level` says; its children are inline runs, as a paragraph's. |
| 14 | `strong` | text | `text` | 4 | A run of strong text in a paragraph or heading. |
| 15 | `emphasis` | text | `text` | 4 | A run of emphasized text in a paragraph or heading. |
| 16 | `code` | text | `text` | 4 | A run of code in a paragraph or heading. |
| 17 | `link` | text | `text` | 4 | A run of text in a paragraph or heading that leads to its `href`: the browser follows it, and the page is not asked. |
| 18 | `image` | text | `text` | 4 | The image at its `src`, in a box of its `image_width` and `image_height`; its text is its alternative text (empty for a decoration). |
| 19 | `link_box` | children | `box` | 4 | A box that leads, as a whole, to its `href`: the browser follows it, and the page is not asked. |
| 20 | `disclosure` | children | `box` | 5 | A button around its label that shows or hides the node its `toggles` names, or opens or closes it when that is a dialog, popover or menu: the browser carries it out, and the page hears of it only when its `report` says so. Its state is `checked`: on while the node is shown. |
| 24 | `scroll` | children | `box` | 5 | A box whose content scrolls inside it along its `scroll_axis`: the reader says where it is scrolled to, and the page is not told. |
| 25 | `list` | children | `box` | 5 | A long list: it says how many rows it has (`total_rows`) and about how high one is (`row_height`), and holds only some of them, each a `row`, in order; a list that does not hold all of them has a `list_rest` after them (docs/VIEW.md, section 16). |
| 26 | `row` | children | `box` | 5 | A row of a list: a box, at the place its `row_index` says. |
| 27 | `list_rest` | children | `box` | 5 | What a list says where only the rows it holds are shown: that they are not all, and a link to the others if there is one. A reader that asks for the rows it needs does not draw it. |
| 28 | `dialog` | children | `box` | 6 | A box shown over the page, in its middle, while the disclosure that toggles it is on: nothing outside it can be used until it is closed (docs/VIEW.md, section 18). |
| 29 | `popover` | children | `box` | 6 | A box shown over the page beside its `anchor` while the disclosure that toggles it is on. A press outside it closes it. |
| 30 | `menu` | children | `box` | 6 | A popover of things to do, its items: the arrow keys, Home, End and first letters move among them, and activating one closes it. |
| 32 | `article` | children | `box` | 6 | Text to read, and the root of a content page: blocks one below the other (paragraphs, headings, item lists, quotes, code blocks, tables, rules, figures, images), with nothing in them that the user acts on but the links (docs/VIEW.md, section 19). |
| 33 | `item_list` | children | `box` | 6 | A bulleted list, or a numbered one when it has a `list_start`: its children are items. |
| 34 | `item` | children | `box` | 6 | An item of an item list: its children are blocks. |
| 35 | `quote` | children | `box` | 6 | A quotation: its children are blocks. |
| 36 | `code_block` | text | `text` | 6 | Code, as it is written: its text, in lines, with its white space, of the `language` it says. |
| 37 | `table` | children | `box` | 6 | A table: its children are its rows. It has as many columns as its longest row has cells, and a shorter row ends with empty ones. |
| 38 | `table_row` | children | `box` | 6 | A row of a table: its children are its cells. The first may be the table's header (`header_row`). |
| 39 | `table_cell` | children | `box` | 6 | A cell of a table's row: its children are blocks. |
| 40 | `rule` | children | `box` | 6 | A line across the page, between two parts of a text. It has no children. |
| 41 | `figure` | children | `box` | 6 | A picture or another block with its caption: its paragraphs are the caption. |
| 42 | `picture` | text | `text` | 6 | The image at its `src`, of a size that is not known before its bytes are there (an `image` says its size); its text is its alternative text. Without a `src` it is that text. |
| 43 | `struck` | text | `text` | 6 | A run of struck-through text in a paragraph or heading. |

Properties (a reader that does not know a property may skip it when its tag is odd):

| Tag | Name | Type | Level | Meaning |
|---|---|---|---|---|
| 1 | `key` | `string` | 1 | The author's id for the node; a producer matches nodes between renders by it. |
| 3 | `label` | `string` | 1 | The accessible label. |
| 5 | `role` | `enum:role` | 1 | The accessible role. |
| 7 | `clickable` | `bool` | 1 | Whether a click on the node is sent to the page as a click event. |
| 9 | `flow` | `enum:flow` | 1 | How the children are laid out (block when absent). |
| 11 | `padding_top` | `length` | 1 | Space inside the top edge. |
| 13 | `padding_right` | `length` | 1 | Space inside the right edge. |
| 15 | `padding_bottom` | `length` | 1 | Space inside the bottom edge. |
| 17 | `padding_left` | `length` | 1 | Space inside the left edge. |
| 19 | `gap` | `length` | 1 | Space between the children of a flex box. |
| 21 | `grow` | `bool` | 1 | Grows and shrinks from a zero basis to share the parent's free space. |
| 23 | `full_width` | `bool` | 1 | As wide as the parent's content box. |
| 25 | `full_height` | `bool` | 1 | As tall as the parent's content box. |
| 27 | `align` | `enum:align` | 1 | Cross-axis placement of the children. |
| 29 | `justify` | `enum:justify` | 1 | Main-axis spreading of the children. |
| 31 | `text_size` | `length` | 1 | The size of text in the node and its descendants. |
| 33 | `bold` | `bool` | 1 | Bold text in the node and its descendants. |
| 35 | `border_width` | `length` | 1 | A solid border of this width on every side. |
| 37 | `corner_radius` | `length` | 1 | The radius of the corners. |
| 39 | `cursor` | `enum:cursor` | 1 | The pointer shape over the node. |
| 41 | `background` | `color` | 1 | The background color. |
| 43 | `text_color` | `color` | 1 | The color of text in the node and its descendants. |
| 45 | `border_color` | `color` | 1 | The border color. |
| 47 | `name` | `string` | 3 | A control's name, unique among the controls of its form: what its field in a submit is called. |
| 49 | `value` | `string` | 3 | A select's or radio group's chosen option (that option's `value`), as the producer writes it; an option's value. |
| 51 | `checked` | `bool` | 3 | A checkbox's or switch's state, or whether what a disclosure toggles is shown, as the producer writes it (off when absent). |
| 53 | `edits` | `count` | 3 | The edit count of the control the producer last saw (0 when absent): its writes to the control's value are based on it. |
| 55 | `disabled` | `bool` | 3 | A control or button the user cannot use or focus. |
| 57 | `read_only` | `bool` | 3 | A text input the user can focus and select in but not edit. |
| 59 | `required` | `bool` | 3 | A control the user is told must be filled in (shown; the page decides what a submit without it means). |
| 61 | `placeholder` | `string` | 3 | The hint a text input shows while it is empty. |
| 63 | `max_length` | `count` | 3 | The most characters (Unicode scalar values) the user can give a text input. |
| 65 | `pending` | `bool` | 3 | A button shown busy: it sends nothing until the producer clears it. |
| 67 | `submits` | `bool` | 3 | A button that submits its form instead of sending a click. |
| 69 | `report` | `enum:report` | 3 | When a text input reports its value to the page (`submit` when absent). |
| 71 | `href` | `url` | 4 | Where a `link` or `link_box` leads. Both must have one. |
| 73 | `heading_level` | `count` | 4 | A heading's level, 1 to 6. Every heading must have one. |
| 75 | `src` | `url` | 4 | Where an image's bytes are. Every image must have one. |
| 77 | `image_width` | `count` | 4 | An image's own width, in pixels: its box has it before the bytes arrive. Every image must have one. |
| 79 | `image_height` | `count` | 4 | An image's own height, in pixels: its box has it before the bytes arrive. Every image must have one. |
| 81 | `hover_background` | `color` | 5 | The background color while the pointer is over the node. |
| 83 | `hover_text_color` | `color` | 5 | The color of text while the pointer is over the node. |
| 85 | `hover_border_color` | `color` | 5 | The border color while the pointer is over the node. |
| 87 | `hover_opacity` | `count` | 5 | How opaque the node and all in it are, 0 to 100 percent, while the pointer is over the node. |
| 89 | `pressed_background` | `color` | 5 | The background color while the pointer is pressed on the node. |
| 91 | `pressed_text_color` | `color` | 5 | The color of text while the pointer is pressed on the node. |
| 93 | `pressed_border_color` | `color` | 5 | The border color while the pointer is pressed on the node. |
| 95 | `pressed_opacity` | `count` | 5 | How opaque the node and all in it are, 0 to 100 percent, while the pointer is pressed on the node. |
| 97 | `focus_background` | `color` | 5 | The background color while the node has the keyboard focus and the browser shows it. |
| 99 | `focus_text_color` | `color` | 5 | The color of text while the node has the keyboard focus and the browser shows it. |
| 101 | `focus_border_color` | `color` | 5 | The border color while the node has the keyboard focus and the browser shows it. |
| 103 | `focus_opacity` | `count` | 5 | How opaque the node and all in it are, 0 to 100 percent, while the node has the keyboard focus and the browser shows it. |
| 105 | `disabled_background` | `color` | 5 | The background color while the node is disabled, or a pending button. |
| 107 | `disabled_text_color` | `color` | 5 | The color of text while the node is disabled, or a pending button. |
| 109 | `disabled_border_color` | `color` | 5 | The border color while the node is disabled, or a pending button. |
| 111 | `disabled_opacity` | `count` | 5 | How opaque the node and all in it are, 0 to 100 percent, while the node is disabled, or a pending button. |
| 113 | `toggles` | `string` | 5 | The `key` of the node a disclosure shows and hides. Every disclosure must have one, and it names one node of the page that is not the disclosure itself, nor around it, nor another disclosure's. |
| 115 | `quiet_time` | `count` | 5 | How long, in milliseconds, the user must not have typed before a text input with `report` `edit` reports what they typed (at once when absent). At most `max_quiet_time`. |
| 117 | `shortcut` | `string` | 5 | The key that activates the node, with its modifiers, while the page has the focus: `secondary-` (command on macOS, control elsewhere) and `shift-`, in that order, before a key of `shortcut_keys`; never one of `reserved_keys`. On a button, a link, a disclosure, a checkbox, a switch or a clickable box. |
| 121 | `scroll_axis` | `enum:scroll_axis` | 5 | The one direction a scroll container scrolls in (vertical when absent). |
| 123 | `max_height` | `length` | 5 | The most a scroll container is high: content longer than it scrolls. |
| 125 | `total_rows` | `count` | 5 | How many rows a list has, held or not. Every list must say it. |
| 127 | `row_height` | `count` | 5 | About how high a row of a list is, in pixels: the room of a row the reader has not drawn yet. Every list must say it. |
| 129 | `row_index` | `count` | 5 | Which of its list's rows a row is, counted from 0. Every row must say it. |
| 161 | `anchor` | `string` | 6 | The `key` of the node a popover or menu is beside (the disclosure that toggles it when absent). It names one node of the page that is not the popover itself, nor in it. |
| 163 | `side` | `enum:side` | 6 | Which side of its anchor a popover or menu is on (below when absent). |
| 165 | `side_align` | `enum:side_align` | 6 | Where along that side it is (at the start when absent). |
| 167 | `must_answer` | `bool` | 6 | A dialog that Escape does not close: the user answers it with what is in it, or leaves the page. |
| 169 | `closes` | `bool` | 6 | A button that closes the dialog, popover or menu it is in when it is activated, whatever else it does. |
| 171 | `tooltip` | `string` | 6 | A few words on what the node does, shown beside it while the pointer rests on it, or while it has the keyboard focus and the browser shows it. On a button, a disclosure, a link box, a clickable box, a checkbox or a switch. |
| 201 | `title` | `string` | 6 | An article's title: what its page is called. |
| 203 | `list_start` | `count` | 6 | The number of an item list's first item: the list is numbered (bulleted when absent). |
| 205 | `language` | `string` | 6 | What a code block is written in, by its usual name (`rust`, `toml`). |
| 207 | `header_row` | `bool` | 6 | A table's first row whose cells say what is in the columns below them. |
| 209 | `text_align` | `enum:text_align` | 6 | Where a table cell's text is (as the page's text when absent). The cells of a column say the same: a reader may draw a column as its first cell that says it. |
| 211 | `as_written` | `bool` | 6 | The white space and line breaks in a paragraph's or heading's runs are kept, not collapsed. |
| 213 | `italic` | `bool` | 6 | A run of text that is emphasized too, whatever its element. |
| 215 | `monospace` | `bool` | 6 | A run of text that is code too, whatever its element. |
| 217 | `strikethrough` | `bool` | 6 | A run of text that is struck through too, whatever its element. |

Enumerated values:

| Enum | Value | Name | Level | Meaning |
|---|---|---|---|---|
| `unit` | 0 | `px` | 1 | Pixels. |
| `flow` | 0 | `block` | 1 | One after another, top to bottom. |
| `flow` | 1 | `row` | 1 | A flex row. |
| `flow` | 2 | `column` | 1 | A flex column. |
| `align` | 0 | `center` | 1 | Centered. |
| `justify` | 0 | `between` | 1 | The free space between the children. |
| `justify` | 1 | `center` | 1 | The children centered. |
| `cursor` | 0 | `pointer` | 1 | A pointing hand. |
| `role` | 0 | `button` | 1 | Something that acts when activated. |
| `role` | 1 | `alert` | 1 | A message that needs attention, such as a failure shown in place. |
| `role` | 2 | `textbox` | 3 | A text input, single-line or multi-line. |
| `role` | 3 | `checkbox` | 3 | A checkbox. |
| `role` | 4 | `switch` | 3 | An on and off switch. |
| `role` | 5 | `radiogroup` | 3 | A group of radio choices. |
| `role` | 6 | `radio` | 3 | One radio choice. |
| `role` | 7 | `combobox` | 3 | A select: one choice out of a list. |
| `role` | 8 | `option` | 3 | One choice of a select. |
| `role` | 9 | `form` | 3 | A form. |
| `outcome` | 0 | `ok` | 2 | Done: the body is the command's answer. |
| `outcome` | 1 | `error` | 2 | It failed: the body is a message (UTF-8). |
| `outcome` | 2 | `refused` | 2 | A capability check refused it (denied, revoked, too many prompts): the body is a message (UTF-8). |
| `outcome` | 3 | `unsupported` | 2 | The host does not carry out this command: the body is empty. |
| `outcome` | 4 | `stale` | 2 | The server no longer has the schema a call was built with: the body is the server's current schema hash (8 bytes, little-endian) or empty. |
| `outcome` | 5 | `status` | 2 | The server answered with an error status: the body is the status (an integer), then a message (UTF-8). |
| `report` | 0 | `submit` | 3 | Only in its form's submit (the default); a disclosure never. |
| `report` | 1 | `done` | 3 | When the user is done with it: the focus leaves it, or Enter in a single-line input, after an edit. |
| `report` | 2 | `edit` | 3 | After every edit. |
| `scroll_axis` | 0 | `vertical` | 5 | Up and down (the default). |
| `scroll_axis` | 1 | `horizontal` | 5 | From side to side: its children are in a row, each as wide as it asks to be. |
| `side` | 0 | `bottom` | 6 | Below it (the default). |
| `side` | 1 | `top` | 6 | Above it. |
| `side` | 2 | `right` | 6 | To its right. |
| `side` | 3 | `left` | 6 | To its left. |
| `side_align` | 0 | `start` | 6 | Their left edges in line, or their top edges beside it (the default). |
| `side_align` | 1 | `center` | 6 | Their middles in line. |
| `side_align` | 2 | `end` | 6 | Their right edges in line, or their bottom edges beside it. |
| `text_align` | 0 | `left` | 6 | At the left. |
| `text_align` | 1 | `center` | 6 | In the middle. |
| `text_align` | 2 | `right` | 6 | At the right. |

Events (record tags of an event sequence):

| Tag | Name | Payload after the node id | Level | Meaning |
|---|---|---|---|---|
| 1 | `click` | none | 1 | The node was clicked or activated. |
| 3 | `value` | edits string | 3 | A text input's value as its report mode says: the input's edit count (an integer), then the value (the rest). |
| 5 | `change` | edits state | 3 | The user changed a checkbox, switch, radio group or select, or a disclosure that reports: its edit count (an integer), then its new state (docs/VIEW.md, section 14). |
| 7 | `submit` | fields | 3 | The user submitted a form: how many named controls it has, then each in tree order: its node id, its name (a string), its edit count and its state. |
| 17 | `viewport` | first last | 5 | A list needs other rows than it holds, for where the user scrolled to: the first and the last it should hold, counted from 0 (two integers, both included). |
| 25 | `timer` | none | 6 | The time of a timer came. It is about no node: where other events have a node's id it has the timer's number, that of the request that started it. |

States a node's look may differ in (section 17), each with a property `<state>_<style>` for each of `background`, `text_color`, `border_color`, `opacity`; where two apply, the later one's shows:

| State | When |
|---|---|
| `focus` | It has the keyboard focus, where the browser shows the focus. |
| `hover` | The pointer is over it. |
| `pressed` | The pointer is pressed on it. |
| `disabled` | The user cannot use it: it is disabled, or a button that is pending. No other state applies then. |

The longest `quiet_time` (section 17) is 10000 milliseconds.

Keys a `shortcut` (section 17) may name, with or without `shift-`: `a`, `b`, `c`, `d`, `e`, `f`, `g`, `h`, `i`, `j`, `k`, `l`, `m`, `n`, `o`, `p`, `q`, `r`, `s`, `t`, `u`, `v`, `w`, `x`, `y`, `z`, `enter`. Those it names by the character they type, so without it: `0`, `1`, `2`, `3`, `4`, `5`, `6`, `7`, `8`, `9`, `/`, `?`.

Keys a `shortcut` may not take, each with who does something with it: the `browser` (its own shortcuts), the `page` (what the browser does with the key in a page), or `web` browsers, which show the same pages:

| Key | Who | What it does |
|---|---|---|
| `secondary-t` | browser | Opens a tab. |
| `secondary-w` | browser | Closes the tab. |
| `secondary-r` | browser | Loads the page again. |
| `secondary-.` | browser | Stops the load. |
| `secondary-[` | browser | Goes back. |
| `secondary-]` | browser | Goes forward. |
| `alt-left` | browser | Goes back. |
| `alt-right` | browser | Goes forward. |
| `secondary-l` | browser | Goes to the URL bar. |
| `secondary-f` | browser | Opens find. |
| `secondary-alt-i` | browser | Shows or hides the developer tools. |
| `secondary-c` | browser | Copies. |
| `secondary-x` | browser | Cuts. |
| `secondary-v` | browser | Pastes. |
| `secondary-a` | browser | Selects everything. |
| `secondary-q` | browser | Quits. |
| `escape` | browser | Closes what the browser opened. |
| `up` | page | Scrolls. |
| `down` | page | Scrolls. |
| `pageup` | page | Scrolls. |
| `pagedown` | page | Scrolls. |
| `space` | page | Scrolls, and activates what has the focus. |
| `shift-space` | page | Scrolls. |
| `home` | page | Scrolls. |
| `end` | page | Scrolls. |
| `secondary-up` | page | Scrolls. |
| `secondary-down` | page | Scrolls. |
| `tab` | page | Moves the focus on. |
| `shift-tab` | page | Moves the focus back. |
| `enter` | page | Activates what has the focus. |
| `shift-enter` | page | Ends a line in a text input. |
| `left` | page | Moves in what has the focus. |
| `right` | page | Moves in what has the focus. |
| `backspace` | page | Edits text. |
| `secondary-z` | page | Takes an edit back. |
| `secondary-shift-z` | page | Makes it again. |
| `secondary-n` | web | Opens a window. |
| `secondary-o` | web | Opens a file. |
| `secondary-p` | web | Prints. |
| `secondary-d` | web | Keeps a bookmark. |
| `secondary-g` | web | Finds the next. |
| `secondary-h` | web | Shows the history, or hides the browser. |
| `secondary-j` | web | Shows the downloads. |
| `secondary-m` | web | Makes the window small. |
| `secondary-u` | web | Shows the page's source. |
| `secondary-y` | web | Shows the history. |
| `secondary-0` | web | Goes to a tab, or sets the size of the page. |
| `secondary-1` | web | Goes to a tab, or sets the size of the page. |
| `secondary-2` | web | Goes to a tab, or sets the size of the page. |
| `secondary-3` | web | Goes to a tab, or sets the size of the page. |
| `secondary-4` | web | Goes to a tab, or sets the size of the page. |
| `secondary-5` | web | Goes to a tab, or sets the size of the page. |
| `secondary-6` | web | Goes to a tab, or sets the size of the page. |
| `secondary-7` | web | Goes to a tab, or sets the size of the page. |
| `secondary-8` | web | Goes to a tab, or sets the size of the page. |
| `secondary-9` | web | Goes to a tab, or sets the size of the page. |
| `secondary-?` | web | Opens the help. |
| `secondary-shift-a` | web | Finds a tab. |
| `secondary-shift-b` | web | Shows the bookmarks. |
| `secondary-shift-c` | web | Inspects the page. |
| `secondary-shift-d` | web | Keeps bookmarks of all tabs. |
| `secondary-shift-g` | web | Finds the one before. |
| `secondary-shift-h` | web | Goes to the first page. |
| `secondary-shift-i` | web | Shows the developer tools. |
| `secondary-shift-j` | web | Shows the console. |
| `secondary-shift-m` | web | Changes the profile. |
| `secondary-shift-n` | web | Opens a private window. |
| `secondary-shift-o` | web | Shows the bookmarks. |
| `secondary-shift-p` | web | Opens a private window. |
| `secondary-shift-q` | web | Leaves the session. |
| `secondary-shift-r` | web | Loads the page again, all of it. |
| `secondary-shift-t` | web | Opens the tab closed last. |
| `secondary-shift-w` | web | Closes the window. |

<!-- end of vocabulary -->

## 13. HTML

A view tree has one HTML form: the wasm shell builds it in the DOM one batch at a time, and a
server writes a page's first frame in it inside `<main>` (`docs/PROTOCOL.md`, section 3.2).
The reference is `rweb_view::html`; an implementation in another language writes the same
bytes for the same tree.

- **Elements.** A node drawn as a box (a `box`, or an unknown element whose fallback is `box`)
  is a `div`; a node drawn as text is its text, escaped, with no element of its own; a node of
  an unknown element with no known fallback is a `div` with `class="rweb-unknown"` and
  `style="display:contents;"`, so its children stand in its place. The other elements are the
  platform's own, under "Text, links and images" and "Controls" below. Children follow in order. The tree is written without
  line breaks; the empty tree is the empty string.
- **Attributes**, each `name="value"` after one space, in this order: `data-rweb-node` (the
  node's id in decimal, on every node's element), then for a box: `class` (`rweb-error` when
  its role is `alert`, else `rweb-box`), `style` (when its style below is not empty),
  `data-rweb-id` (its `key`), `role` (its `role`, or `button` when it has none and is `clickable`), `tabindex="0"`
  (when `clickable` is true), `aria-label` (its `label`), `aria-keyshortcuts` (its `shortcut`,
  when `clickable` is true, as below) and `title` (its tooltip, as below). A property that is absent, or a bool that is false, writes
  nothing.
- **Text, links and images.** After `data-rweb-node`, a run has `class` (a `link` only), `style`
  (what it is besides its element, when it is: `font-weight:700;` when `bold`, `font-style:italic;`
  when `italic`, `font-family:monospace;` when `monospace`, and when `strikethrough`
  `text-decoration:line-through;`, for a `link` `text-decoration:underline line-through;`),
  `data-rweb-id` (its `key`), and a `link` then `aria-label` (its `label`), `aria-keyshortcuts` and
  `href`. The
  others have `class`, `style`, `data-rweb-id`, `role` and `aria-label` as a control has
  (below), and then the attributes of the last column. Their `style` is never empty: it starts
  with the declarations of the table, and the node's own follow.

  | Element | Tag | `class` | `style` starts with | Then |
  |---|---|---|---|---|
  | `paragraph` | `p` | `rweb-text` | `margin:0;` | |
  | `heading` | `h1` to `h6`, by its `heading_level` | `rweb-heading` | `margin:0;` | |
  | `strong`, `emphasis`, `code` | `strong`, `em`, `code` | | | |
  | `struck` | `s` | | | |
  | `link` | `a` | `rweb-link` | | `href` |
  | `link_box` | `a` | `rweb-link-box` | `display:block;color:inherit;text-decoration:none;` | `aria-keyshortcuts`, `title`, `href` |
  | `image` | `img` | `rweb-image` | `display:block;max-width:100%;object-fit:contain;` | `src`, `alt` (its text, also when empty), `width`, `height`, both in decimal |

  The style of a paragraph or heading that is `as_written` starts with
  `margin:0;white-space:pre-wrap;`. A paragraph that is a child of a `figure` is its `figcaption`.
  A run holds its text; a paragraph, a heading and a `link_box` hold their children. An `img` has
  no content and no end tag. A `heading` whose level changes is another element around the same
  children. A `text` in a paragraph has no element of its own, as anywhere: a producer that wants
  its page taken over as it is (`docs/WEB.md`) writes no two in a row.
- **Scroll containers and long lists** (section 16) are each a `div` with the attributes of a
  control (below), in the same order, and their children in it:

  | Element | `class` | `role` | `style` starts with | Then |
  |---|---|---|---|---|
  | `scroll` | `rweb-scroll` | | `overflow:hidden auto;`, or for a `horizontal` one `overflow:auto hidden;display:grid;grid-auto-flow:column;grid-auto-columns:max-content;`; then its `max_height` as `max-height:` | |
  | `list` | `rweb-list` | `list` | `display:flex;flex-direction:column;` | |
  | `row` | `rweb-row` | `listitem` | | `aria-setsize` (its list's `total_rows`), `aria-posinset` (its `row_index` and one more), both in decimal |
  | `list_rest` | `rweb-rest` | `listitem` | | |

  A horizontal container has no `flow` and no `justify`, and a list no `flow`, `align`, `justify`,
  `gap` or padding, though they are set: where their children are is settled. No attribute says
  how high a row is thought to be, and nothing leaves room for the rows that are not there.
- **Dialogs, popovers and menus** (section 18) have the attributes of a control (below), in the same
  order, and their children in them. A `dialog` is a `dialog` with the class `rweb-dialog` and then
  *`open`*; a `popover` and a `menu` are each a `div`, with the class `rweb-popover` and `rweb-menu`.
  So without the shell each is in sight where it is in the page. No attribute says what only the shell
  makes true: there is no `popover`, no `aria-modal`, no `aria-haspopup` and no role of a menu, and
  what they declare (`anchor`, `side`, `side_align`, `must_answer`, `closes`) writes none.
- **Blocks of a text** (section 19) have the same attributes as a paragraph, in the same order, and
  their children in them:

  | Element | Tag | `class` | `style` starts with | Then |
  |---|---|---|---|---|
  | `article` | `article` | `rweb-article` | `display:flex;flex-direction:column;gap:12px;` | |
  | `item_list` | `ul`, or `ol` with a `list_start` | `rweb-items` | `margin:0;` | `start` (its `list_start`, when that is not 1) |
  | `item` | `li` | `rweb-item` | | |
  | `quote` | `blockquote` | `rweb-quote` | `margin:0;padding-left:16px;border-left:3px solid;display:flex;flex-direction:column;gap:12px;` | |
  | `code_block` | `pre` | `rweb-code` | `margin:0;overflow:auto;` | |
  | `table` | `table` | `rweb-table` | `border-collapse:collapse;` | |
  | `table_row` | `tr` | `rweb-table-row` | | |
  | `table_cell` | `td`, or `th` in a `header_row` | `rweb-cell` | `padding:4px 8px;`, then `text-align:left;`, `…center;` or `…right;` by its `text_align` | `scope="col"` (a `th`) |
  | `rule` | `hr` | `rweb-rule` | `margin:0;` | |
  | `figure` | `figure` | `rweb-figure` | `margin:0;` | |
  | `picture` | `img` | `rweb-picture` | `display:block;max-width:100%;` | `src` (when it has one), `alt` (its text, also when empty) |

  A `pre` holds one `code`, with `class="language-…"` when the block says its `language`, and the text
  in that; a `table` holds one `tbody`, with its rows in it. Neither has a node id. An `hr` and an `img`
  have no content and no end tag. A list that becomes numbered, or no longer is, a row that becomes the
  header, and a paragraph or cell that moves to where it is another element, is another element around
  the same children.
- **Controls.** After `data-rweb-node`, each has these, in this order: `class` (in the table),
  `style` (when its style is not empty), `data-rweb-id` (its `key`), `role` (its `role`, or the
  one in the table when it has none) and `aria-label` (its `label`). Then come the attributes of
  the table's last column, in its order. An attribute named after a property is written when the
  property is set, one in *italics* is a boolean attribute: its name alone, when the condition
  holds (without one: when the bool property of that name is true). `read_only` is `readonly`,
  `max_length` is `maxlength`, in decimal.

  | Element | Tag | `class` | `role` | Then |
  |---|---|---|---|---|
  | `form` | `form` | `rweb-form` | `form` | `method="dialog"` |
  | `button` | `button` | `rweb-button` | | `aria-keyshortcuts`, `title`, `type` (`submit` when it `submits`, else `button`), *`disabled`* (when it is `disabled` or `pending`), `aria-busy="true"` (when it is `pending`) |
  | `disclosure` | `button` | `rweb-disclosure` | | `aria-keyshortcuts`, `title`, `type="button"`, *`disabled`* |
  | `text_input` | `input` | `rweb-input` | | `type="text"`, `name`, `value` (its text, also when empty), `placeholder`, `maxlength`, *`required`*, *`readonly`*, *`disabled`* |
  | `text_area` | `textarea` | `rweb-textarea` | | `name`, `placeholder`, `maxlength`, *`required`*, *`readonly`*, *`disabled`* |
  | `checkbox` | `label` | `rweb-check` | | `title` |
  | `switch` | `label` | `rweb-switch` | | `title` |
  | `radio_group` | `div` | `rweb-radios` | `radiogroup` | |
  | `select` | `select` | `rweb-select` | | `name`, *`required`*, *`disabled`* |
  | `option` of a `select` | `option` | `rweb-option` | | `value` (empty when it has none), *`disabled`* (when it or its select is `disabled`), *`selected`* (when its select has a `value` and it is this option's) |
  | any other `option` | `label` | `rweb-option` | | |

  An `input` has no content and no end tag. A `textarea` holds the node's text, after one more
  line break when the text starts with one (an HTML parser drops the first). An `option` holds
  its text. Each `label` starts with an `input` that has no node id, no content and no end tag,
  and then holds the node's children, or an option's text:
  - in a checkbox or switch: `type="checkbox"`, `role="switch"` (a switch only), `name`,
    *`required`*, *`disabled`*, *`checked`*, `aria-keyshortcuts`, `title`;
  - in an option: `type="radio"`, `name` (`rweb-` and the parent's node id, in decimal), `value`
    (empty when it has none), *`disabled`* (when it or its radio group is `disabled`),
    *`checked`* (when its radio group has a `value` and it is this option's).

  Everything is what the producer wrote; what the user changed since is never in the HTML, and
  `submits`, `report` and `edits` write no attribute beyond the `type` above. Nor do a
  disclosure's `toggles` and `checked`: without the shell nothing could show again what was hidden,
  so what a disclosure toggles is always in the HTML and in sight (section 17).
- **`aria-keyshortcuts`** says a node's `shortcut` (section 17) where it is of one of the elements above
  that have it: `Shift+` when it has `shift-`, then the key with its first letter in upper case. One
  with `secondary-` is two keys with a space between, `Control+` and `Meta+` before the rest, since the
  server cannot know which one the reader's keyboard has: `Control+Enter Meta+Enter`. It tells
  assistive technology of the key and binds nothing; there is never an `accesskey`.
- **`title`** is a node's `tooltip` (section 18) as it is, where it is of one of the elements above that
  have it, and not empty. A checkbox or switch has it on its `label` and on the `input` in it.
- **Style**, of a box, a control and the elements above that have one: one group of declarations per property, in this order,
  each `name:value;`: `flow` row or column as `display:flex;flex-direction:row;` or `…column;`
  (`block` writes nothing); the four paddings as one `padding:` when all four are set and equal, else
  `padding-top:`, `padding-right:`, `padding-bottom:`, `padding-left:` for those set; `gap:`;
  `grow` as `flex:1 1 0%;`; `full_width` as `width:100%;`; `full_height` as `height:100%;`;
  `align=center` as `align-items:center;`; `justify` as `justify-content:space-between;` or
  `justify-content:center;`; `text_size` as `font-size:`; `bold` as `font-weight:700;`;
  `border_width` as `border-width:` then `border-style:solid;`; `corner_radius` as
  `border-radius:`; `cursor=pointer` as `cursor:pointer;`; then `background-color:`, `color:`
  (`text_color`) and `border-color:`. A length is its number as in the text forms (section 10,
  the shortest decimal that reads back as the same binary32, never with an exponent) followed by
  `px`; a color is `#rrggbb` when its alpha is 255, else `#rrggbbaa`, in lowercase. Then come the
  styles of states (section 17), in tag order: each a custom property named `--rweb-` and the
  property's name with `-` for `_`, holding the color, or the percentage as `80%`:
  `--rweb-hover-background:#eeeeee;`.
- **Style sheet.** A page that holds a view tree, or loads the shell that builds one, has one
  `style` element in its head, before the shell's own: a line break, then these rules in this
  order, a line each, the same bytes for every page (`rweb_view::html::stylesheet`). For each
  state of the vocabulary, in its order, and each style a state may set, in its order:
  `:where([style*="NAME:"]WHEN){DECLARATION:var(NAME)!important}`, where NAME is the custom
  property above, DECLARATION is `background-color`, `color`, `border-color` or `opacity`, and
  WHEN is

  | State | WHEN |
  |---|---|
  | `hover` | `:hover:not(:disabled,:has(>input:disabled))` |
  | `focus` | `:is(:focus-visible,:has(>input:focus-visible))` |
  | `pressed` | `:active:not(:disabled,:has(>input:disabled))` |
  | `disabled` | `:is(:disabled,:has(>input:disabled))` |

  Eight more rules are last. The first is `:where([data-rweb-node][hidden]){display:none!important}`:
  the shell sets `hidden` on what a disclosure hides, and an element whose `style` says `display:flex`
  would show in spite of it. The next four are of `dialog[data-rweb-node]`, which is a plain box in the
  page until a script opens it; of the same when it is `:modal`, in the middle of the window; of its
  `::backdrop`, which dims the page; and of `[data-rweb-over]`, the attribute the shell sets on a
  popover or menu it shows, which it puts in its place. What is over the page has the background and
  text color of the window and a shadow, is as large as what it holds and at most as the window, and
  then scrolls. All of this gives way to what the node's own `style` says, but for its margin. The last
  three are for tooltips, since a web browser shows a `title` to the pointer alone: while an element of
  the page with a `title` has the keyboard focus, its `::after` holds the same text, below the
  element; or, in a `scroll` or in what is over the page, which would cut that off, after what the element
  holds. The text is no part of the element's name (`content` says so with an empty alternative).

  So what a node declares shows on its own element, by the platform's own states, with no script; a
  control inside a `label` is in a state when its `input` is.
- **Escaping.** Text: `&`, `<` and `>` as `&amp;`, `&lt;` and `&gt;`, and NUL as U+FFFD.
  Attribute values, between double quotes: the same, and `"`, `'` and `` ` `` as `&quot;`,
  `&#39;` and `&#96;`.

## 14. Controls: who owns what

A text input is edited in two places at once: by the user, in the browser, and by the page,
whose answer to a keystroke arrives after the next one. One rule keeps them apart: **the
browser owns what the user is doing, and the page's value is a write that applies only where the
user has not moved on.**

| The browser owns | The page owns |
|---|---|
| a text input's value while it is edited, its caret, selection and composition (an input method's uncommitted text) | what each control is: its name, label, options, limits, whether it is disabled, read-only, required or pending |
| whether a checkbox or switch is on, which option is chosen and whether a disclosure is open, from the user's last change on | the value each control starts with, and its writes to it (below) |
| the focus, its order (the tree's order, without what is disabled or hidden) and what focus, hover, press, disabled and pending look like, under what a page declares of it (section 17) | nothing: a page cannot move the focus, but by opening a dialog or menu (section 18) |

`rweb_view::control` holds the browser's side (`Controls`) for every reader, next to its tree:
the desktop browser and the wasm shell both use it, and neither decides anything of this section
itself.

### Edit counts and the page's writes

Every control has an **edit count**: 0 when its node is created, one more after every change the
user makes (an edit that leaves the same text is none), never lower while the node lives. Every
event that carries a control's state carries its count.

A producer writes a control's value with the operations of any property: a text input's `text`, a
checkbox's, switch's or disclosure's `checked`, a radio group's or select's `value`. The control's `edits`
property says which count the producer had seen; it stays as last set, and no `edits` is 0. A
write of `edits` alone is not a write of the value. When a batch is applied, each value written
in it is decided once, from the control's state and the tree the batch leaves:

| The control | The write is based on | What happens |
|---|---|---|
| just created | (nothing yet) | its value is the producer's, with count 0 |
| any | a lower count than the producer wrote before | the whole batch is refused: `edits_backwards` |
| any | a higher count than the user's | the whole batch is refused: `edits_ahead` |
| any | a lower count than the user's | dropped: the user changed it since |
| a text input with the focus, composing or not | the user's count | dropped: it is never overwritten while the user is in it |
| a text input without the focus; any other control | the user's count | applied; the count stays (a write is not an edit) |

A dropped write is not an error and changes nothing of the control; the rest of its batch
applies. The value a producer wrote stays in the tree, which is always what the producer's
operations made it: what a control **shows** is asked of `Controls::shown`. A dropped write is
not kept for later: a page that still wants its value writes it again, based on what it hears
next. So a write that finds the user in the input is dropped for good, and is not tried again when
they leave it. An author who writes to an input the user may be in (to format it, say) reports it
with `done`: that `value` comes when the user leaves it, and a write in answer to it applies.

A snapshot replaces the tree, and keeps the state of every control whose node id and element it
keeps; its values are writes like any others. A control a snapshot brings that the reader had no
state of (a reader that joins a page the user already changed elsewhere) starts at the count the
snapshot carries. The answer to a lost answer, a snapshot asked for after a refused batch, and
the first frame of a page that a reader already shows are all such snapshots: none of them takes
back what the user typed.

Nothing of this needs the producer near. A server's write carries the count the server had seen
when it made it, however long the answer takes, and the one decision above drops it if the user
typed on meanwhile. What a server must do for it, in any language, is `docs/PROTOCOL.md`, section
11.8.

A select whose value names none of its options shows its first one, and that is what a submit
carries; a radio group's chooses none.

### What the user does and what is sent

| The user | Sent | Unless |
|---|---|---|
| edits a text input | a `value` when its `report` is `edit`, after its `quiet_time` if it has one (section 17) | it is disabled or read-only, the text is longer than `max_length` characters or `max_input_bytes`, or holds a line break in a single-line input: refused, with the text as it was |
| leaves a text input, or presses Enter in a single-line one | a `value` when its `report` is `done` and it changed since the last one | |
| presses Enter in a single-line input | then its form's `submit` | the form has no submitting button that is neither disabled nor pending |
| flips a checkbox or switch, or chooses another option | a `change` | it is disabled |
| opens or closes a disclosure | a `change` when its `report` is `done` or `edit` | it is disabled |
| activates a button that `submits` | its form's `submit` | it is disabled or pending |
| activates another button, or a box, that is `clickable` | a `click` | a button is disabled or pending |

Nothing but a box and a button, or an unknown element drawn as one of them, sends a `click`,
whatever its `clickable` says: a form is submitted, a control changed, a link followed by the
browser, and text is part of the box around it. A page takes no other (`docs/GUEST.md`, section 2).

A text input whose `report` is `submit` (the default) sends its value only in its form's
`submit`. A `submit` carries every control of the form that has a name, in tree order, disabled
ones included, each with its count; one larger than `max_submit_bytes` is refused where it is
made. Nothing is ever cut to fit a limit.

Text an input method holds uncommitted is never an edit: it is not counted, not reported and not
overwritten. What it commits is one edit.

`required` is shown and not enforced: what a submit without the value means is the page's to
say. So is every other check: a submit is a user's input, and the server that gets it checks it.

### What waits to be sent

While a page's call runs, or an answer of its server is on its way, what the user does waits in
one queue, the same for a guest and for a server:

| What the user did | What waits already | What becomes of it |
|---|---|---|
| typed: a `value` | an older `value` of the same input, and no `submit` carrying the input after it | it takes that one's place in the queue: one report, the newest text, its count |
| typed: a `value` | anything else | it goes last |
| a click, a `change`, a `submit` | anything | it goes last; it is never merged with another or left out |
| scrolled a long list: a `viewport` | an older `viewport` of the same list | it takes that one's place in the queue: one question, for where the user is now |
| scrolled a long list: a `viewport` | anything else | it goes last |
| nothing: a `timer` of the page came | the same timer's `timer` | it is not sent: a page that is behind is called once |
| nothing: a `timer` of the page came | anything else | it goes last |

A value is state, and so is where a list is scrolled to: only the newest matters. The others
happened, each of them. A page may
therefore see an input's count rise by more than one between two `value` events. A `value` typed
after a `submit` that waits stays after it: a page that heard the newer text first would take the
submit's older text for the newest.

A server follows the same table for what it is sent (`docs/PROTOCOL.md`, section 11.2): the events
of one request are as they would be after they had waited together, before the first handler runs,
and those that wait for a handler wait by it. However many times a client says where a list is
scrolled to, or that a timer's time came, the page is asked once. A guest need not: its host keeps
the queue.

A click, a `change` or a `submit` that finds the queue full does nothing: the control does not
change, and a `value` still finds room, so no typing is lost; so does a `timer`, of which there are
few. A `viewport` that finds no room is
not sent, and the reader asks again. A `submit` holds what the form shows when it is made. A
button the page does not draw as `pending` takes a second click, and a second submit goes after
the first: a page that must act once checks its own state in the handler, as it does for a guest.

### A page started again

A page whose server no longer has it is loaded again (`docs/PROTOCOL.md`, section 11.6). The
fresh page is another instance, whose node ids mean nothing in the old one, and whose first frame
knows nothing of the user. `Controls::restarted` carries the user's side over, in one place for
every reader. One that cannot keep the old page itself (the wasm shell, which loads a new document:
`docs/WEB.md`) keeps what the user entered: `Controls::entered` writes it as a snapshot that holds
the controls the user changed, in their forms, with what each shows and its count, and nothing else
of the page; `Controls::restarted_from` reads that within the limits of any snapshot and gives the
same result, but for the focus, which went with the document. (A control that takes a secret, if
the vocabulary gains one, is never written so: `ControlKind::may_be_kept` decides it for each kind.)

| A control of the old page | In the fresh frame | What happens |
|---|---|---|
| the user changed | exactly one control has its form, kind and name, and the old page had one such control | the user's value stays in it. Its count goes on: the higher of the old count and one more than the frame's, so nothing the fresh page wrote so far is based on it |
| the user changed, a choice | that control has no such option | the frame's value shows; the choice is left over |
| the user changed | none, or several | left over |
| the user did not change | (any) | the frame's value shows, except in a text input the user is in, which keeps its text |

A form is known by its name, or its key; a control by its name, or its key if it has none; a
disclosure by what it toggles. One the user opened stays open and one they closed stays closed,
also where only `Controls::entered` is kept, which holds an empty box for what it toggles. But that is
nothing the user entered (`Controls::has_entries`): one that has no place is not left over, and a
reader that can keep nothing starts the page again all the same. The focus and an input method's
uncommitted text go along to the same control. What is left over is
given back with the control's name and value (`Restarted::left`), and the reader says it to the
user: nothing they entered goes without a word. The fresh page hears of what it was given as of
anything entered before it ran (below). A click or a `submit` the old instance never answered is
not sent again: only the server that is gone knew whether it had run.

### Before the page runs

A page's first frame shows before its code runs, and its controls work at once: the reader keeps
the user's side of that frame (`Controls::waiting`) and sends nothing. The first snapshot the
page's code makes is applied over it like any other; it was built without knowing what the user
typed, is based on count 0, and so overwrites nothing the user changed. Then
(`Controls::takeover`) each text input that reports edits (`edit` or `done`) and each other
control the user changed sends one event with its state, and a button pressed or Enter made
meanwhile is carried out after them.

## 15. Text, links and images

**Text.** A `paragraph` is one text: its children are **runs** (`text`, `strong`, `emphasis`,
`code`, `link`), which follow each other with nothing between them and wrap together, a run
breaking over a line where its words do. A `heading` is the same with a level, 1 to 6: its size
follows from the level unless the node says a `text_size`. White space is a page's
in HTML: a run of it is one space, and none starts or ends the paragraph. A run says what its
words are, not how they look: it takes no style, no `clickable` and no role. Text that is not in
a paragraph is a `text` in a box, as it has always been.

**Links.** A `link` (words in a paragraph) and a `link_box` (a whole box: a card, a row) say where
they lead, in `href`. A link is **declared navigation, not an event**: the browser follows it, with
what the user may ask of any link of a document, and the page is neither asked nor told. A page
that wants to act on a press has a button. A link inside a `clickable` box takes the press for
itself, so nothing inside a link may take one.

**URLs.** An `href` or `src` is relative, or has one of the vocabulary's schemes (`urls` in
`vocabulary.json`: the one list, for documents too), and holds only the characters a URL holds as
they are: anything else is percent-encoded by who writes it. It is not empty and does not start with
`//`. Everything else is `bad_url` and refuses its batch: `javascript:` and `data:`, and what
another parser could read as one of them (a tab in a scheme, a `\` for a `/`). A value that was read
is therefore safe to write in HTML, and there is no second place to check it. Whether a link may be
**followed**, and an image **loaded**, is then the browser's rule, the same as for a document.

**Images.** An `image` says where it is (`src`), its `image_width` and `image_height` in pixels, and
its alternative text (the node's text; empty, or none written, for one that only decorates). The
size is what makes its box, before the bytes are there and when they never are: the width it says,
or its container's when that is less, and the height it says. The picture fits inside, whole, in its
own proportions. When it cannot be shown, its text stands in the box. An image is only looked at:
nothing in it runs.

**For assistive technology** a heading is a heading with its level, a link a link named by its
words (or its `label`), a paragraph a paragraph, and an image an image named by its text; one
without text is left out. Links are reached with the keyboard in the tree's order, with the
controls.

**What rweb's readers do** is in `docs/BROWSER.md` (following, fetching ahead, loading) and
`docs/WEB.md` (the same elements in an ordinary browser, which follows and loads by itself).

**Not in the vocabulary:** selecting and copying a page's text where the platform does not give it;
styles for a link under the pointer or one already followed; several sources for one image; video
and sound.

## 16. Scrolling and long lists

**The browser scrolls.** How far a page, or a scroll container in it, is scrolled belongs to the
browser, as the focus does: the user moves it, and the browser brings into view what gets the
focus. A page is not told that it was scrolled, cannot ask where it is, and cannot set it.

A page taller than its room scrolls up and down without saying anything. A **`scroll`** is a box
whose content scrolls inside it, in the one direction its `scroll_axis` says: up and down, or from
side to side with its children in a row, each as wide as it asks to be. It is at most `max_height`
high; without one it is as high as its content (or as the box it `grow`s in leaves it). Containers
may be inside one another: the innermost under the pointer scrolls, and at its end the one around
it goes on.

**A long list** has more rows than are worth sending. A **`list`** says how many it has in all
(`total_rows`) and about how high one is (`row_height`), and holds only some of them: each a
**`row`** with its `row_index`, counted from 0, in ascending order. Rows need not follow each
other. What a list does not hold, it admits: a list with fewer rows than it has ends with a
**`list_rest`**, which says that there are more and links to them if the page has a place for
that.

A list is laid out in what is around it: it has no scrolling of its own, and scrolls with the page
or the container it is in.

**A reader that asks for rows** (one that runs the page, or is connected to what does):

- puts each row at its place among all the list has, with **empty room** where rows are missing:
  as high as they were when they were last drawn, or as the list says if they never were. It does
  not draw the `list_rest`;
- measures the rows it draws, and works out from their real heights where the others are;
- keeps the user's place: what is at the top of the view is a row and a distance into it, not a
  number of pixels. So rows above it may come, go, or turn out higher than they were thought to
  be, and what the user reads stays. At the very top of what scrolls it stays at the top;
- sends the page a **`viewport`** event with the first and the last row the list should hold, when
  a row within two heights of the view, above or below it, is not there: for everything within
  three heights of the view. So an event is sent once per height scrolled, not per movement, and
  the user can go on for two more before they see empty room;
- sends at most one per drawn frame, never one for what it already asked for, and does not hold a
  new range back while an answer for another is on its way. Of two that wait in the queue for the
  same list only the newer is sent (section 14);
- leaves a list that is hidden (section 17) alone, itself or with what it is in: none of it is in
  view, so it needs no rows, and the heights of its rows stay as they were measured. It is looked
  at again once it shows. A row that is hidden in a list that is not has no height.

The page answers with a patch like any other: it renders the rows of the range it was told, and
the producer sends the rows that are new and removes those that are gone. A row keeps its node
while it has the same `key`, or, without keys, only its place among the rows held; so rows have
keys. An answer for a place the user has left still applies, puts its rows at their places, and
moves nothing. A page may hold more or fewer rows than it was asked for, and rows elsewhere too
(the first ones, say). The event says what is needed, not what must be done.

The page takes the event when the list, as the page drew it last, has every row of the range, and
they are no more than `max_list_rows`; `rweb_view::control::taken` is the rule. The list may have
got shorter while the event was on its way. Such an event runs nothing and is no error, and the
reader asks again when it draws the list with its new number of rows: what it asked of a list of
another length it no longer waits for.

`rweb_view::list` is all of this but the drawing: where rows are (`RowHeights`), when to ask and
for what (`ListRows`), and what keeps the user's place (`Landmark`). The desktop browser and the
wasm shell both use it. Its memory is by the rows that were measured, never by the number a list
declares.

**A reader that does not ask** (HTML with no script, a reader of an earlier level, a page that
stopped) shows the rows the list holds, one after another, and then the `list_rest`. It leaves no
room for the others and does not look as if it were all.

**For assistive technology** a list is a list and a row an item of it that says which one it is
and of how many, held or not (`aria-posinset` and `aria-setsize` in HTML). A page says neither:
they follow from `row_index` and `total_rows`.

**Bounds.** A list is refused when what it says and what it holds do not agree (section 3), and
its numbers are bounded (section 4): a million rows, and as many pixels as positions are drawn
exactly for. One inside a row of another is allowed, and no deeper.

**Not in the vocabulary:** long lists that scroll sideways, grids, headers that stay in view,
lists that do not know how many rows they have, moving rows by dragging, and a way for a page to
scroll.

## 17. What the browser carries out by itself

A page's code runs in a guest or on a server, and what it draws comes after it heard. Some of what
an interface does needs no code: a page **declares** it, as properties, and the browser carries it
out, at once, with nothing sent. It is the same on a page that runs in the browser, on one its
server drives and on one whose code has not started. None of it is a script: a page says what,
from the short lists here, and can say nothing else.

What a page declares it can change like any property, and a reader that does not know it shows the
page without it (section 6): the page still works.

### State styles

A node may say how its look differs in each **state** of the vocabulary's list (section 12): while
the pointer is over it, while it has the keyboard focus, while it is pressed, while the user cannot
use it. A state may set its background, its text color, its border color and its opacity, each a
property of its own (`hover_background`), and nothing that moves anything: a layout is the same in
every state.

- The style of a state lies over the node's own. Where two states hold, the later one of the list
  shows, style by style: a pressed node is under the pointer too, and what `pressed` does not say
  stays as `hover` says.
- The disabled state is a node's that is `disabled`, or a button's that is `pending`; then no other
  state applies. `behaviour::StateStyle::laid` is the one place that decides what is laid over
  what.
- Hover and pressed are of the node the pointer is in and of the nodes around it, as everywhere on
  the platform. The focus is where the browser shows it: after a click it may show none.
- What the browser itself does to a button under the pointer or pressed shows only while the page
  says nothing of its background: neither the node's own nor one of a state that holds.
- An opacity is a whole number from 0 to 100, and draws the node with all that is in it.
- The page is not told that a state holds, and cannot ask.

Which states a node can be in follows from what it is: any box, a `scroll`, a `list` and a `row`
among them, can be under the pointer or pressed; only what takes the focus can have it, and only a
button or a control can be disabled. A scroll container takes the focus while it holds more than it
shows and nothing in it takes it. A style for a state a node is never in does nothing. The focus also keeps the look the browser gives
it: a page can add to how it shows and cannot take it away.

### Disclosures

A `disclosure` is a button that shows or hides another node of the page: the one whose `key` its
`toggles` names. A click, Enter or Space on it opens what it closed and closes what it opened, and
the page takes no part.

- **Its state is a control's** (section 14): `checked` is on while the node is shown, and the page
  gives the value it starts with (closed, when it gives none). From the user's first change on it is
  the browser's, with an edit count, and what the page writes to it is decided by the one rule
  there. It is in no form's `submit`.
- **The page hears of it only if it asks.** With no `report` nothing is sent, ever. With `done` or
  `edit` each change is a `change` event. A page that is not told does not know the user's count, so
  what it writes after the user changed it is dropped: a page that opens and closes by itself asks
  to be told.
- **Hidden** is a node whose disclosure is closed, with all that is in it: it takes no room, takes no
  focus and is not there for assistive technology. It stays in the tree with its state: a text input
  in it keeps its text and is in its form's `submit`. When what has the focus gets hidden the focus
  goes nowhere, and an input's `done` report is sent as when the user leaves it.
- **What it may name** is checked with every batch that could change it (section 3, check 14), so a
  tree never holds a disclosure that toggles nothing, itself or what it is in. A page that removes a
  node removes or changes its disclosure in the same batch.
- **What scrolls** is named like any other node: a `scroll`, a `list`, one `row` of it. A hidden list
  asks for no rows. The rows of a list come and go as the user scrolls, so a disclosure and what it
  toggles belong in the same row, where they come and go together. One left outside the row toggles
  nothing once the row is gone, and that batch is refused. A row that comes back is another node: its
  disclosure starts as the page writes it, and a page that wants to remember what was open asks to be
  told.
- **Two disclosures may each be in what the other toggles.** What is hidden follows from which are
  closed, and from nothing else, so nothing goes round: with both closed both are hidden, and only a
  write of the page shows one again.
- **For assistive technology** it is a button that says whether it is expanded and what it controls.
  Both follow from the above: a page declares neither.
- It works before the page's code runs, on every kind of page. A page that asks to be told hears of
  it then once, with the state it is in when the code starts.

A reader that does not know a disclosure draws its label in a box and shows what it toggles. The
HTML without the shell does the same, with a button that does nothing.

### Quiet time

A text input that reports each edit (`report` `edit`) may declare a `quiet_time` in milliseconds:
its `value` is then sent when the user has not typed for that long, once, with the text and the
count it has by then. A page that searches as the user types asks once for each pause and not once
for each letter.

- **It is sent at once** when the user is done with the input: it loses the focus (to another node,
  or because it was hidden), or they press Enter in it.
- **It comes before what the user does next.** Anything else the page hears of (a click, a `change`,
  a `submit`) sends the report that waits first, so the page hears what happened in the order it
  happened, and a `submit` never carries a text the page was not told of. What the page does not hear
  of leaves it waiting.
- **While an input method composes** in the input nothing is due: the user is typing.
- **When it is due is worked out from the last edit whenever it is asked**, with what the tree says
  then: a page that takes the quiet time away, or disables the input, has the report due at once; one
  that changes `report` has none due.
- **Only the input the user is in waits**, so at most one report does. A reader that has no clock,
  and one whose page's code has not started, holds nothing back for it: the first reports each edit,
  the second one report when the code starts.
- **It comes before the queue** of section 14, not in place of it. A report that is due goes into the
  queue as any `value` does: while the page is busy it takes the place of an older one of the same
  input there. So a slow page with a quiet time still gets one report, the newest, and the quiet time
  is not counted again.

On an input that reports another way, and on any other element, a `quiet_time` does nothing. A
reader that does not know it reports each edit.

`Controls::tick` takes the reader's time and returns the report that is due, and
`Controls::next_report` says when one will be: neither the controls nor anything under them reads a
clock.

### Keys

A node may name a key that activates it, as its `shortcut`: pressing the key does what a click on the
node does, and the page hears of it as of a click, or not at all, just the same. A button, a link, a
box that is `clickable` or a `link_box`, a disclosure, a checkbox and a switch can have one. On any
other node it does nothing.

- **How it is written.** `secondary-` when command (on macOS) or control (elsewhere) is held, then
  `shift-` when shift is, then the key: `k`, `shift-k`, `secondary-enter`. The keys are two lists of the
  vocabulary (section 12). A letter and `enter` are themselves, in lower case. A digit, `/` and `?` are
  the character typed, whatever a keyboard needs for it, so they are never written with `shift-`. No
  other modifier can be named: on many keyboards they type characters. Each key is written in one
  way, and anything else is refused (`bad_shortcut`).
- **What a page may not bind** is one list, `reserved_keys` in the vocabulary: the browser's own
  shortcuts, what it does with keys in every page (scrolling, moving the focus, editing text) and what
  web browsers do with them, since they show the same pages. The browser binds its own shortcuts from
  that list and the check of a batch refuses what is on it, so a page can take none of them and never
  finds out by trying. Keys that web browsers have a use for and that pages take by custom (`secondary-s`,
  `secondary-k`, `secondary-b`, `secondary-e`, `secondary-i`) are not on it.
- **When it counts.** While the page has the focus: a key pressed in the URL bar, in find or anywhere
  else of the browser's is not the page's. Where the user types (a text input, or a select, in which a
  letter chooses an option) only a key with `secondary-` counts, and none while an input method
  composes. A key held down counts once.
- **Which node.** The first, in the order of the tree, that names the key and that the user could
  click: not one that is disabled, pending or hidden. So a page may name one key in several places of
  which it shows one. One that is scrolled out of view counts, and nothing scrolls to it; a row that
  the list does not hold has no key.
- **The key goes no further.** A key that activates a node does nothing else: `secondary-enter` in a text
  input is no Enter there. A key that activates none is as if the page had not named it.
- **What has the focus keeps its own keys.** Enter and Space activate a button, a disclosure or a
  clickable box that has the focus, whatever it is inside of, and scroll nothing. The other keys that
  scroll do, from there outwards (section 16): they are nobody's to bind.
- **It is a click in every way.** Before the page's code runs it waits as a click does, and a report that
  waits for its quiet time is sent before it.
- **For assistive technology** the node says its key.

A reader that does not know a `shortcut` does nothing on the key, and the node is there to be clicked:
a page says in its text what the key does, and lets nothing depend on it. The two lists are part of a
level: a page that names a key a later level adds is refused by a reader of this one, so a key that
pages may bind is not taken back, and one that is added gets a property of its own.

`Controls::shortcut` is the one place that says which node a key activates.

## 18. Dialogs, popovers and menus

A page may show a part of itself over the rest: a **dialog**, a **popover** or a **menu**. Each is
declared like the rest of what the browser carries out by itself (section 17). A page says what is in it and
what opens it; opening it, putting it in its place, the keys in it and closing it are the browser's,
at once and with nothing sent.

### What opens and closes one

- **It is what a disclosure toggles** (section 17), and open while that disclosure is on. That is its only
  state, so everything said there and in section 14 of a disclosure's state holds: the browser owns
  it from the user's first change on, a page's write to it is decided by the one rule, the page hears
  of it only if the disclosure asks (`report`), and it works before the page's code runs. Closing one in
  any of the ways below turns its disclosure off, which counts as an edit and is reported as if the
  user had pressed it.
- **Escape** closes the last one opened. A dialog that says it `must_answer` it does not close.
- **A press outside** a popover or menu closes it, and then does what it does. A press in one that was
  opened from it is not outside, and one on its own disclosure closes it as a press there does. A press
  outside a dialog does nothing.
- **A button that `closes`** closes the nearest dialog, popover or menu it is in, once it is pressed,
  and does what else it does: it sends its `click` when it is `clickable`, and its form when it
  `submits`. One that does neither closes without the page hearing of it.
- **Choosing an item** of a menu closes the menu, with the menu it was opened from.
- **Opening another** popover or menu closes those that it is not opened from.
- **Losing its place** closes a popover or menu: its anchor or its disclosure is hidden, or the anchor
  is scrolled out of sight. What holds a dialog being hidden closes that too.

The user cannot be kept in one. Whatever a page opens is in the page's area, however often it opens it,
so the browser's own controls stay in reach and lead away from the page, also from a dialog that
must be answered (`docs/SECURITY.md`).

### Dialogs

A dialog is shown in the middle of the page's area, over the rest, which cannot be used while it is open: it
is **inert**, so it takes no press, no focus and no key, a `shortcut` in it does nothing, and assistive technology
does not find it. A dialog may open another; then all but the last is inert.

### Popovers and menus

A popover is shown beside its **anchor**: the node whose `key` is its `anchor`, or its disclosure when it names
none. It is on the `side` it says (`bottom`, when it says none) and along that side as
`side_align` says (`start`, when it says none).

- **Where it goes** is `overlay::place`, from the sizes of the anchor, the popover and the page's area. It goes to the
  opposite side when it does not fit where it is declared and there is more room there. Then it is
  moved into the area; one that is larger than the area shows its top left corner, and scrolls. It moves along when its anchor does.
- **It is not modal.** The rest of the page can be used while it is open.
- **It is over the page, not in what it is declared in.** A `scroll`, a `list` or a `row` around it cuts nothing of
  it off, and it takes no room there. It goes with a row that goes, as everything in the row does.
- It and its disclosure are in the same dialog, or both in none, since the user could not use one of
  the two otherwise.

A menu is a popover that holds items to choose from. An item is anything in it that takes the
focus: a button, a link, a clickable box, a checkbox, a switch, or a disclosure that opens a dialog or another menu. A menu holds no
text input, no list or group of options, no long list, no disclosure of anything else and no
dialog, popover or menu: what an item opens is beside the menu in the tree, not in it. A menu may
be opened from an item of another menu, and none from an item of that.

| Key, in a menu | What it does |
|---|---|
| down, up | the next and the previous item, round the ends |
| Home, End | the first and the last item |
| a character | the next item whose label, or else whose text, starts with it |
| right, on an item that opens a menu | opens it |
| left, in a menu opened from another | closes it |
| Tab | closes it, with the menu it was opened from |
| Enter, Space | choose the item, as anywhere |

`Controls::overlay_key` is the one place that says so.

### The focus

- Opening a dialog or menu moves the focus to the first node in it that can take it, or to the
  dialog or menu itself when none can. Opening a popover leaves it where it is.
- Closing one that the focus was in gives it back to the disclosure that opened it, or to what had it
  when the page opened it. When that cannot take it any more, it goes to the disclosure of what that is
  in, and so on outwards.
- Tab goes round what is in an open dialog: nothing else of the page can take the focus. (A web browser
  may let it out to its own controls on the way round.)
- An input the focus leaves sends its `done` report first, as when the user leaves it.

This is the one way that a page moves the focus, and it cannot say where to.

### For assistive technology

What each is follows from what it is, and a page declares none of it: a dialog is a modal dialog and a
menu a menu, whose buttons are menu items and whose checkboxes and switches menu items that can be
checked. A disclosure that opens one says so, whether it is open, and which node it is. A page names a dialog or a
menu with its `label`.

### Tooltips

What the user presses may have a **`tooltip`**: a few words on what it does. The browser shows them beside
it once the pointer has rested on it for a moment, and while it has the keyboard focus and the browser
shows that. Only a button, a disclosure, a `link_box`, a clickable box, a checkbox or a switch has one,
also while it is disabled; anywhere else the property says nothing.

- One shows at a time, and the page never hears of it. It is no node: nothing in it can be used,
  selected or focused, and the pointer goes through it.
- It goes when the pointer or the focus goes, and a press of any key or of the pointer sends it away until
  one of them comes to a node again.
- It describes its node to assistive technology, whether it shows or not. It does not name it: that is
  its text or `label`.
- A reader that does not know it shows nothing. So it says nothing that the user has to know.

### Bounds

Each has a disclosure of its own, so a page has at most `max_disclosures` of them, and at most
`max_open_overlays` are open. A page that writes more as open is refused, and a disclosure the user presses
beyond that opens nothing. Without colors of its own one has the browser's background and text color.

A reader that does not know them shows the box its disclosure shows and hides, where it is in the
page, with nothing inert and nothing that closes it but the disclosure. So a page puts a dialog's text and
buttons in an order that reads well there, and makes no handler depend on a dialog's being modal.

## 19. Text to read

**An article** is a text: blocks, one below the other. It is what a page is made of that is there to
be read (an article, documentation, the description of a product), written by a server in any language
and shown by a reader as a document: laid out only where the user is, however long it is, and
searched, selected and copied as one text. A page that is nothing but an article is a **content
page**: it runs nothing, no server keeps anything for it, and it is sent a screen at a time
(`docs/PROTOCOL.md`, section 4.12).

**Its blocks:**

- a `paragraph` and a `heading` (section 15);
- an `item_list` of `item`s, each of which holds blocks, so lists are in lists. With a `list_start` its
  items are numbered from that; without one they have bullets;
- a `quote`, which holds blocks;
- a `code_block`: its text as written, and the `language` it is in, by the name people use for it. What
  a reader does with the name is its own affair; one it does not know changes nothing;
- a `table` of `table_row`s of `table_cell`s. The first row may say that it is the header
  (`header_row`). A cell holds blocks, commonly one paragraph, and says itself where its text is
  (`text_align`). **A table is as wide as its longest row:** a row with fewer cells ends with empty
  ones, and one with more cells than the header has columns without a heading. Neither is an error,
  and no cell is left out;
- a `rule`, a line between two parts, which holds nothing;
- a `picture`, an image whose size nobody said; and an `image` (section 15), whose size is known before
  it is there. A reader may lay a text out again when a picture turns out as high as it is, so a
  producer that knows the size sends an `image`;
- a `figure`: a picture, or another block, with its paragraphs as its caption.

**Runs.** The runs of a paragraph are not inside one another. A run has one element, and what it is
besides that it says in properties: `bold`, `italic`, `monospace` and `strikethrough`. So a link in
which one word is strong is three links to one place, which follow each other with nothing between
them, and a reader takes them for one. On a `text` in a paragraph these say nothing: it is a run of the
element that says it. A paragraph's white space is collapsed (section 15) unless it is `as_written`:
then a line break in a run is one, and the spaces are as many as were written.

**What an article may hold.** Those blocks, runs, texts and plain boxes (which are what is in them), at
any depth; nothing that the user acts on but the links. A control, a button, a disclosure, a box that is
`clickable` or a link, a container that scrolls, a long list, a dialog, popover or menu (section 18) and
another article are `misplaced` in one. The other way round a dialog, popover or menu may hold an article,
and a popover may have a block of one as its anchor. A `tooltip` says nothing on what an article holds,
since the user presses none of it but links in a text, which have none. An element that a reader does not
know is taken for what it draws instead (section 6), so a later level can add blocks. The blocks can be
used outside an article too, in any page, and then they hold what a box may hold.

**An article that grows.** A content page is not one batch but a list of them: each is the snapshot of
an article with some of the blocks, and the page is their blocks, one after another, under the title of
the first (`docs/PROTOCOL.md`, section 4.12, has how they travel). Nothing in one refers to a node of
another, so a later one cannot change, move or remove what is there: what the user reads, has selected
or has found stays where it is. A reader checks each as any snapshot; one it refuses changes nothing,
and it keeps what it has. There may be any number of them, so none declares a template (section 20;
`too_many_templates`): each says all that it is with its own bytes.

**Bounds.** What nests, rows and columns are bounded (section 4); a code block is a text and bounded as
one. Over all the articles of a content page together, its nodes, its bytes and its images are bounded
as one tree's.

**For assistive technology** an article, a list and which item of how many, a quotation, a table with
its headers, and a figure with its caption are what they are; a page says none of it. In HTML they are
the platform's own elements.

**What rweb's readers do.** The desktop browser shows a content page in its document view
(`docs/BROWSER.md`), and a server writes it as plain HTML, with no script.

**Not in the vocabulary:** cells that span rows or columns, footnotes, definition lists, tasks that can
be ticked, formulas, and notes in the margin.

## 20. Templates

The rows of a long list have the same boxes, styles and links, and differ in a few words. A
**template** says a subtree once, with numbered **holes** for what differs, and a **use** of it says
what fills them and where the subtree goes.

**A use is the operations it stands for.** Before anything is checked against the tree, a reader
writes out every use, in the batch's order: for each node of the template, in order, `create`, `set`
if it has properties, `text` if its text is not empty, then `insert` under its parent in the template
at its index there, or for the first node what the use says. These are the operations of a snapshot
(section 7) and are checked as such: a use may fail as any operation may (section 3), at the use's
record. The tree, the controls (section 14), whoever mirrors the tree and the page's events see only
them.

**The nodes' ids** are counted up from the one the use names: the first node has `first`, the next
`first + 1`, and so on in the order of the template's nodes, which is document order. They are ids like
any others, which the producer gives out and never gives twice, and a later patch changes a node of a
use by its id. A use whose last id would be past 32 bits is `integer_too_large`.

**How long a template lasts.** It can be used in the batch that declares it, after the declaration, and
in every later patch. A snapshot starts again with none: it uses only what it declares itself, and a
use of a template from before it is `no_such_template`. No record takes a template back or changes it:
declaring one with the id of another is `template_exists`, also in one batch. A refused batch adds no
template, and a refused snapshot leaves the templates there were, as it leaves the tree. Two trees with
the same nodes are the same tree, whatever templates were declared on the way, and the encoding of a tree
(section 7) says none of them: a reader that goes on taking a producer's patches keeps its templates with
its tree, and does not build that again from its encoding.

### The bytes of a template

```
id       integer      the template's own, not 0; it is no node's
holes    integer      how many holes it has
nodes    to the end of the payload
```

Each node is its length, an integer, then as many bytes:

```
depth     integer     0 for the first node, and for no other
element   integer     not 0
fallback  integer     0 for none
slots     to the end of the node
```

The nodes are in document order. A node is at most one deeper than the one before it, and its parent is
the last node before it that is one less deep; its index is the number of that parent's children before
it. So the nodes make one subtree, whatever the depths are, and none can hold another template.

A **slot** is a property or the text: the property's tag, or 0 for the text; then a hole's number, or 0
for none; and with 0 for the hole, the value, as its length and its bytes. Tags ascend strictly within
a node, as in a `set`, so the text comes first and nothing comes twice. A value has the bytes it has in
a `set`, and what is said there of tags and values a reader does not know holds here.

Holes are numbered from 1. One may be in several places, all of which take values of one type of the
table below (any two enumerated properties take the same), and each is in at least one; otherwise it is
`bad_template`. A number past `holes` is `hole_out_of_range`.

### The bytes of a use

```
template  integer     the template's id
first     integer     the id of its first node
parent    integer     the node it goes under, or 0: it is the tree, and its first node the root
index     integer     its index there; not there when parent is 0
values    to the end of the payload
```

There is one value for each hole, in the holes' order (`hole_count`). Each starts with a byte that says
its type, and ends where the type says:

| Byte | Type | Then |
|---|---|---|
| 1 | `bool` | one byte |
| 2 | `length` | five bytes |
| 3 | `color` | four bytes |
| 4 | `string` | a length, then as many bytes; also for a text |
| 5 | `url` | a length, then as many bytes |
| 6 | an enumerated value | an integer |
| 7 | `count` | an integer |

The bytes are those of the type in a `set` (section 2), and a value that is not of the type it says is
`bad_hole_value`. A value of another type than its hole takes is `hole_mistyped`; a hole that only
properties unknown to the reader have takes any. An enumerated value or a unit the reader does not know
clears its property, as in a `set`.

### Bounds

A template's size, nodes and holes, the size of a value and the number of templates are bounded (section
4). What uses write out is bounded by what a batch may be, as if it had been sent: `max_ops` operations
and `max_batch_bytes` bytes, counted while they are written, so a short batch that stands for an endless
one is refused where it passes the bound, and no more than the bound is ever written out. The limits of
a node's text, of a property's value and of the tree are those of any batch. Nothing is allocated by a
number that a template or a use says.

### Who writes them

Both records have even tags: a reader of an earlier level refuses the batch, so a producer writes them
only for a reader that is known to read level 7. They are a shorter way to send what can be sent without
them, and a producer may always do that.

Any producer may write any template. The crate's does it by itself, for the rows of lists
(`Producer::for_level`, for a reader of level 7 or later), and so does the one of the TypeScript SDK;
the author of a page has nothing to do with it. They make their batch as section 8 says, and then have
rows that the batch creates said shorter, by one rule:

- **Which rows share a template.** Two rows are **alike** when they have the same elements in the same
  places, and each node of one has the same properties set as that node of the other. The values and
  the texts may be anything, an empty text included. What is alike is found by comparing just that, so
  it is never a guess: a row that has one node or one property more is of another kind, and each kind
  has templates of its own.
- **A row that a template says**, one the reader has, for a row of its kind, and with nothing else
  where that is the same in every use, is sent as a use of it: of several, of the first.
- **The rows of a kind that are left** get one new template together, at the start of the batch. What is
  the same in all of them, and in the last template of their kind, is fixed. What differs is a hole,
  each a hole of its own, numbered in document order. So what differed once has a hole from then on.
  Kinds get theirs in the order of the first row of each in the batch, with the ids 1, 2 and so on.
- **They get it only** if there are two of them, or a template of their kind before it, and only if it is
  shorter: if its record and those of its uses take fewer bytes than the operations they stand for,
  before anything compresses them. Otherwise, and past one of the bounds above, they go as they are; so
  a batch is never larger than without templates. In the rows that go as they are, the rows of the lists
  that they hold are then looked at in the same way, those in all of them together and in the order of
  the batch.
- **A row with more nodes than a template may have**, or with a text or a value longer than a hole may
  be, is of no kind: the rows of the lists it holds are looked at together with the rows around it, not
  after them.
- **A row is taken only as far as its nodes' ids count up** by one from its first, since a use gives no
  others. So it is in a snapshot, where a node of a row was replaced since the row was made: the row is
  of the kind of what it has before that node. What follows is no part of it and goes as it is, but for
  the rows that begin after that node, in whichever list: they are looked at together with the rows
  around it.
- **A snapshot** starts again with no template, the one after `Producer::resync` too, and declares
  what it uses.

The same descriptions in the same order give the same bytes, from either (`vectors/18-rows.json`).
Which templates there are is no rule of the format, though: a reader takes any, and another producer
may choose others. The Zig SDK has no descriptions to compare, since a page changes its tree in place.
There a page declares a template and makes nodes by it (`Tree.template`, `Tree.use`), and the SDK sends
them as uses to a host that reads them, and as plain operations to any other.

For a producer written by hand, `Template::of` finds the template that several described nodes are uses
of, by the same comparison, and `Template::values` is what a use fills it with to be one of them
(`Template.of` and `values` in TypeScript).
