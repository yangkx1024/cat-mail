//! HTML sanitization and reader transformations for email bodies.
//!
//! [`sanitize_html`] cleans incoming HTML before storage by stripping scripts and active
//! content and rewriting stylesheets and `style` attributes so they cannot fetch remote
//! resources (`css.rs`). Downstream passes re-run the same sanitizer to preserve those
//! guarantees while resolving or blocking images, embedding inline parts, and recoloring
//! for dark mode (`dark.rs`). [`text()`] extracts plain text for storage, snippets, and
//! search.
//!
//! All functions are pure string transforms with no IO, async code, or protocol logic.
//!
//! Stored message bodies keep the output of [`sanitize_html`] at parse time. Changing its
//! output fails a fingerprint test in `catmail-proto`, which governs bumps to
//! `catmail_proto::mime::CONTENT_VERSION`.

#![forbid(unsafe_code)]

mod css;
mod dark;
mod images;
mod quotes;
mod sanitize;
mod text;
mod tokens;

pub use dark::DarkPalette;
pub use images::{
    Image, MAX_REMOTE_IMAGES, Served, ServedImage, cid_image_ids, embed_inline_images,
    remote_image_url, rename_cid_images, serve_images, sniff_image,
};
pub use quotes::{
    QUOTE_FOLD_STYLE, QuoteLabels, fold_trailing_quote, plain_text_html, split_trailing_quote,
};
pub use sanitize::{nested, sanitize_html, without_sheet};
pub use text::{escape, quoted_text_html, split_address, text, text_and_preheader, visible};
