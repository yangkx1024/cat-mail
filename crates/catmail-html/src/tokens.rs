//! Wrapper around the `html5ever` tokenizer used by passes over sanitized HTML without
//! building a DOM tree that could re-nest or move content.

use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};

pub(super) fn tokenize<S: TokenSink>(html: &str, sink: S) -> S {
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink
}

/// Returns the tokenizer state the HTML tree builder enters after start tag `name` (in
/// HTML namespace) so `<style>` text or `<style>` inside `<textarea>` is tokenized as
/// browsers parse it.
pub(super) fn after_start_tag<H>(name: &str) -> TokenSinkResult<H> {
    match name {
        "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
            TokenSinkResult::RawData(RawKind::Rawtext)
        }
        "script" => TokenSinkResult::RawData(RawKind::ScriptData),
        "title" | "textarea" => TokenSinkResult::RawData(RawKind::Rcdata),
        "plaintext" => TokenSinkResult::Plaintext,
        _ => TokenSinkResult::Continue,
    }
}
