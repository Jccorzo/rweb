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
}

impl Limits {
    /// The defaults: the browser's bounds on an interactive page today (128 levels, 20,000
    /// nodes), batches up to the protocol's frame cap (16 MiB), string bounds that fit them,
    /// bounds on forms: 64 KiB in a text input, 1,024 options in a list, 1,024 named
    /// controls in a form, 1 MiB in a submit; and bounds on text and images: 1,024 runs in a
    /// paragraph, 8 KiB in a URL (as long as the browser follows), 8,192 pixels on an image's
    /// side, 256 images.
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
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
