# The view format

<!-- vocabulary: generated from crates/rweb-view/vocabulary.json -->

Vocabulary level 1.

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

Commands: none assigned yet (they share the operations' tag space).

Elements:

| Tag | Name | Content | Level | Meaning |
|---|---|---|---|---|
| 1 | `box` | children | 1 | A box: lays out its children in its flow. |
| 2 | `text` | text | 1 | A string, drawn as text (never markup). |

Properties (all skippable: odd tags):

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

Events (record tags of an event sequence):

| Tag | Name | Payload after the node id | Level | Meaning |
|---|---|---|---|---|
| 1 | `click` | none | 1 | The node was clicked or activated. |

<!-- end of vocabulary -->
