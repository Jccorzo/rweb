//! The bounds every reader and producer applies. They are always on.

/// Bounds on what a batch can carry and what a tree can hold.
///
/// One value is passed to every decode, apply and render. A batch that would break any of them
/// is refused whole; nothing is truncated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The deepest a tree may be, counting the root as one level.
    pub max_depth: usize,
    /// The most nodes a tree may hold.
    pub max_nodes: usize,
    /// The longest text of one text node, in bytes.
    pub max_text_bytes: usize,
    /// The longest value of one string property, in bytes.
    pub max_value_bytes: usize,
    /// The most bytes of text and string values in a whole tree.
    pub max_tree_bytes: usize,
    /// The most records (operations, or events) in one batch.
    pub max_ops: usize,
    /// The most bytes in one batch.
    pub max_batch_bytes: usize,
    /// The longest value of a text input (single-line or multi-line), in bytes: what a
    /// producer writes and what the user can type.
    pub max_input_bytes: usize,
    /// The most options a select or radio group may hold.
    pub max_options: usize,
    /// The most named controls a form may hold.
    pub max_form_controls: usize,
    /// The most bytes of one submit event's payload.
    pub max_submit_bytes: usize,
    /// The most inline runs a paragraph or heading may hold.
    pub max_runs: usize,
    /// The longest URL, in bytes.
    pub max_url_bytes: usize,
    /// The widest and the tallest an image may say it is, in pixels.
    pub max_image_side: u32,
    /// The most images in a whole tree.
    pub max_images: usize,
    /// The most styles of states (`hover_background` and the like) in a whole tree.
    pub max_state_styles: usize,
    /// The most disclosures in a whole tree.
    pub max_disclosures: usize,
    /// The most dialogs, popovers and menus a page may have open at once. How many a tree may
    /// hold follows from [`Limits::max_disclosures`]: each has one of its own.
    pub max_open_overlays: usize,
    /// The most keys a whole tree may bind.
    pub max_shortcuts: usize,
    /// The most rows a list may hold at once, and the most a viewport event may ask for.
    pub max_list_rows: usize,
    /// The most rows a list may say it has.
    pub max_total_rows: u32,
    /// The highest a row may say it is, in pixels.
    pub max_row_height: u32,
    /// The highest a list may be, in pixels: its rows times the height it says they have.
    pub max_list_height: u32,
    /// The most lists that may be inside one another.
    pub max_list_depth: usize,
    /// The most quotes, item lists, tables and figures that may be inside one another.
    pub max_block_depth: usize,
    /// The most rows a table may hold, its header counted.
    pub max_table_rows: usize,
    /// The most cells a row of a table may hold.
    pub max_table_columns: usize,
    /// The most templates a tree may have.
    pub max_templates: usize,
    /// The most bytes the record that declares a template may have.
    pub max_template_bytes: usize,
    /// The most nodes a template may have.
    pub max_template_nodes: usize,
    /// The most holes a template may have.
    pub max_template_holes: usize,
    /// The longest value a use of a template may fill a hole with, in bytes.
    pub max_hole_bytes: usize,
}

impl Limits {
    /// The defaults: the browser's bounds on an interactive page today (128 levels, 20,000
    /// nodes), batches up to the protocol's frame cap (16 MiB), string bounds that fit them,
    /// bounds on forms: 64 KiB in a text input, 1,024 options in a list, 1,024 named
    /// controls in a form, 1 MiB in a submit; and bounds on text and images: 1,024 runs in a
    /// paragraph, 8 KiB in a URL (as long as the browser follows), 8,192 pixels on an image's
    /// side, 256 images; and bounds on what a page declares for the browser to carry out: 8,192
    /// styles of states, 1,024 disclosures, 8 open dialogs, popovers and menus, and 256 keys; and bounds on long lists: 1,000 rows
    /// held at once out of at most 1,000,000, 8,192 pixels in a row and 8,388,608 in a list (up
    /// to there a position is exact to half a pixel in a 32-bit float), a list in a row of
    /// another and no deeper; and bounds on text to read: 32 quotes, item lists, tables and
    /// figures inside one another, and 4,096 rows of 128 cells in a table; and bounds on templates:
    /// 64 of them, each of 64 nodes, 64 holes and 64 KiB, and 64 KiB in a value. What the uses of
    /// them write out has the bounds of what is sent: [`Limits::max_ops`] and
    /// [`Limits::max_batch_bytes`].
    pub const DEFAULT: Self = Self {
        max_depth: 128,
        max_nodes: 20_000,
        max_text_bytes: 1024 * 1024,
        max_value_bytes: 16 * 1024,
        max_tree_bytes: 16 * 1024 * 1024,
        max_ops: 128 * 1024,
        max_batch_bytes: 16 * 1024 * 1024,
        max_input_bytes: 64 * 1024,
        max_options: 1024,
        max_form_controls: 1024,
        max_submit_bytes: 1024 * 1024,
        max_runs: 1024,
        max_url_bytes: 8 * 1024,
        max_image_side: 8192,
        max_images: 256,
        max_state_styles: 8192,
        max_disclosures: 1024,
        max_open_overlays: 8,
        max_shortcuts: 256,
        max_list_rows: 1000,
        max_total_rows: 1_000_000,
        max_row_height: 8192,
        max_list_height: 8 * 1024 * 1024,
        max_list_depth: 2,
        max_block_depth: 32,
        max_table_rows: 4096,
        max_table_columns: 128,
        max_templates: 64,
        max_template_bytes: 64 * 1024,
        max_template_nodes: 64,
        max_template_holes: 64,
        max_hole_bytes: 64 * 1024,
    };

    /// The bounds on a content page (`docs/VIEW.md`, section 19): the defaults, but for its
    /// nodes, 100,000 of them, in place of the 20,000 a page that is laid out whole may have, and
    /// for templates, of which it has none. A document view lays out only what is near the window,
    /// so a long text costs its reader the text, not the layout. And a frame of such a page may
    /// hold any number of trees, each bounded by itself, so what each says has to be there: with
    /// templates a few bytes would stand for as much as a tree may hold.
    pub const CONTENT: Self = Self {
        max_nodes: 100_000,
        max_templates: 0,
        ..Self::DEFAULT
    };

    /// The size of a request that carries a page's events to a server (`docs/PROTOCOL.md`,
    /// "Server-driven pages"): the largest single event, and room for the records around it.
    /// A client sends no larger request (what does not fit goes with the next one) and a server
    /// must take one this large, so a form within [`Limits::max_submit_bytes`] can always be
    /// sent, and one over it is refused where the user is, before anything is sent.
    pub const fn max_events_bytes(&self) -> usize {
        /// An input record's and an event record's tag and length, and a value report's node,
        /// edit count and length, each at its longest.
        const RECORDS: usize = 64;
        let largest = if self.max_submit_bytes > self.max_input_bytes {
            self.max_submit_bytes
        } else {
            self.max_input_bytes
        };
        largest + RECORDS
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
