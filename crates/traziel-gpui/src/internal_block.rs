//! Machine-readable blocks inside assistant prose, such as the orchestration
//! plan. `split` separates the readable text from them on every call, from the
//! first fragment of a streamed reply to a reloaded history, so a block is never
//! drawn. The stored text is untouched: the engine still reads the raw reply.
//!
//! A new internal block only needs its tag in `TAGS`.
use std::borrow::Cow;

/// Tags whose `<tag>…</tag>` content is internal.
pub(crate) const TAGS: &[&str] = &[
    orchestration::TAG,
    traziel_core::workflow::flow::QUESTIONS_TAG,
    traziel_core::workflow::flow::CONTRACT_TAG,
    traziel_core::workflow::flow::REVIEW_TAG,
    traziel_core::workflow::flow::VERDICT_TAG,
    traziel_core::workflow::flow::DOCS_TAG,
    traziel_core::workflow::audit::AUDIT_TAG,
];

/// The blocks of the engineering workflow, set apart like the plan but never
/// parsed as one.
pub(crate) fn is_workflow(tag: &str) -> bool {
    traziel_core::workflow::flow::TAGS.contains(&tag)
}

pub(crate) mod orchestration {
    pub(crate) const TAG: &str = "traziel_orchestration";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub tag: &'static str,
    /// What stood between the tags. Everything after the opening tag while the
    /// block is still arriving.
    pub body: String,
    /// The closing tag arrived.
    pub complete: bool,
}

impl Block {
    /// The block as the model wrote it, for the engine's own parser.
    pub(crate) fn raw(&self) -> String {
        format!(
            "<{tag}>{}{}",
            self.body,
            if self.complete {
                format!("</{}>", self.tag)
            } else {
                String::new()
            },
            tag = self.tag
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Split<'a> {
    /// The reply without its internal blocks; text on both sides is kept.
    pub visible: Cow<'a, str>,
    pub blocks: Vec<Block>,
}

/// Separates `text` from its internal blocks. With `streaming`, a trailing
/// fragment that may be the start of an opening tag (`<traziel_or`) is held
/// back until the next chunk shows what it is. Code spans and fences are
/// ordinary text, so a reply that quotes a tag is shown whole.
pub(crate) fn split<'a>(text: &'a str, tags: &[&'static str], streaming: bool) -> Split<'a> {
    if !text.contains('<') {
        return Split {
            visible: Cow::Borrowed(text),
            blocks: Vec::new(),
        };
    }
    let bytes = text.as_bytes();
    let mut pieces: Vec<Option<&str>> = Vec::new();
    let mut blocks = Vec::new();
    let (mut copied, mut at) = (0, 0);
    let mut fence: Option<(u8, usize)> = None;
    let mut line_start = true;
    while at < bytes.len() {
        if line_start {
            line_start = false;
            let (marker, run) = fence_marker(&text[at..]);
            if run >= 3 {
                fence = match fence {
                    None => Some((marker, run)),
                    Some((open, size))
                        if open == marker && run >= size && closes(&text[at..], run) =>
                    {
                        None
                    }
                    keep => keep,
                };
                at = line_end(text, at);
                line_start = true;
                continue;
            }
        }
        if fence.is_some() {
            at = line_end(text, at);
            line_start = true;
            continue;
        }
        match bytes[at] {
            b'\n' => {
                line_start = true;
                at += 1;
            }
            b'`' => {
                let run = bytes[at..].iter().take_while(|b| **b == b'`').count();
                at = inline_code_end(text, at, run).unwrap_or(at + run);
            }
            b'<' => {
                let rest = &text[at..];
                // Imported replies hold the tags under earlier names.
                let opened = tags.iter().find_map(|tag| {
                    [(*tag).to_owned(), traziel_core::legacy::name(tag)]
                        .into_iter()
                        .find(|name| {
                            rest.strip_prefix('<')
                                .and_then(|r| r.strip_prefix(name.as_str()))
                                .is_some_and(|r| r.starts_with('>'))
                        })
                        .map(|name| (*tag, name))
                });
                if let Some((tag, name)) = opened {
                    let open = name.len() + 2;
                    let close = format!("</{name}>");
                    if let Some(end) = rest[open..].find(&close) {
                        pieces.push(Some(&text[copied..at]));
                        pieces.push(None);
                        blocks.push(Block {
                            tag,
                            body: rest[open..open + end].to_owned(),
                            complete: true,
                        });
                        at += open + end + close.len();
                        copied = at;
                        continue;
                    }
                    // A reply that only mentions the tag goes on in prose; a
                    // block is JSON (possibly in a fence) or not yet written.
                    let body = &rest[open..];
                    if body
                        .trim_start()
                        .chars()
                        .next()
                        .is_none_or(|c| matches!(c, '{' | '[' | '`'))
                    {
                        pieces.push(Some(&text[copied..at]));
                        pieces.push(None);
                        blocks.push(Block {
                            tag,
                            body: body.to_owned(),
                            complete: false,
                        });
                        copied = bytes.len();
                        break;
                    }
                } else if streaming
                    && tags.iter().any(|tag| {
                        format!("<{tag}>").len() > rest.len()
                            && format!("<{tag}>").starts_with(rest)
                    })
                {
                    pieces.push(Some(&text[copied..at]));
                    copied = bytes.len();
                    break;
                }
                at += 1;
            }
            _ => at += 1,
        }
    }
    if pieces.is_empty() {
        return Split {
            visible: Cow::Borrowed(text),
            blocks,
        };
    }
    if copied < bytes.len() {
        pieces.push(Some(&text[copied..]));
    }
    Split {
        visible: Cow::Owned(join(&pieces)),
        blocks,
    }
}

/// Joins the pieces around removed blocks (`None`), leaving one break where
/// they were. Whitespace before a block that ends the text is kept, so the
/// shown text only ever grows while a reply streams.
fn join(pieces: &[Option<&str>]) -> String {
    let mut out = String::new();
    let mut gap: Option<bool> = None;
    for piece in pieces {
        let Some(text) = piece else {
            let trimmed = out.trim_end().len();
            let newline = out[trimmed..].contains('\n');
            gap = Some(newline || gap.unwrap_or(false));
            continue;
        };
        let mut text = *text;
        if let Some(newline) = gap {
            let trimmed = text.trim_start();
            let newline = newline || text[..text.len() - trimmed.len()].contains('\n');
            if trimmed.is_empty() {
                gap = Some(newline);
                continue;
            }
            text = trimmed;
            let kept = out.trim_end().len();
            out.truncate(kept);
            if !out.is_empty() {
                out.push_str(if newline { "\n\n" } else { " " });
            }
            gap = None;
        }
        out.push_str(text);
    }
    out
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |n| at + n + 1)
}

/// A fence marker: up to three spaces, then three or more backticks or tildes.
fn fence_marker(line: &str) -> (u8, usize) {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return (0, 0);
    }
    match trimmed.bytes().next() {
        Some(marker @ (b'`' | b'~')) => {
            (marker, trimmed.bytes().take_while(|b| *b == marker).count())
        }
        _ => (0, 0),
    }
}

/// Nothing but spaces follows the closing marker on its line.
fn closes(line: &str, run: usize) -> bool {
    let marker_start = line.len() - line.trim_start_matches(' ').len();
    line[marker_start + run..]
        .split('\n')
        .next()
        .is_some_and(|rest| rest.trim().is_empty())
}

/// The end of an inline code span opened by `run` backticks at `at`, within
/// the paragraph.
fn inline_code_end(text: &str, at: usize, run: usize) -> Option<usize> {
    let rest = &text[at + run..];
    let paragraph = rest.find("\n\n").unwrap_or(rest.len());
    let rest = &rest[..paragraph];
    let mut from = 0;
    while let Some(found) = rest[from..].find('`') {
        let start = from + found;
        let len = rest[start..].bytes().take_while(|b| *b == b'`').count();
        if len == run {
            return Some(at + run + start + len);
        }
        from = start + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = r#"{"title":"T","summary":"S","tasks":[]}"#;
    fn message() -> String {
        format!(
            "Here is the plan.\n\n<traziel_orchestration>{PLAN}</traziel_orchestration>\n\nPress Start."
        )
    }
    fn visible(text: &str, streaming: bool) -> String {
        split(text, TAGS, streaming).visible.into_owned()
    }

    #[test]
    fn a_block_is_removed_and_the_text_around_it_kept() {
        let text = message();
        let split = split(&text, TAGS, false);
        assert_eq!(split.visible, "Here is the plan.\n\nPress Start.");
        assert_eq!(split.blocks.len(), 1);
        assert!(split.blocks[0].complete);
        assert_eq!(split.blocks[0].body, PLAN);
        assert_eq!(
            split.blocks[0].raw(),
            format!("<traziel_orchestration>{PLAN}</traziel_orchestration>")
        );
    }

    #[test]
    fn plain_text_is_borrowed_untouched() {
        let split = split("a < b and 1 <2", TAGS, true);
        assert!(matches!(split.visible, Cow::Borrowed(_)));
        assert!(split.blocks.is_empty());
    }

    #[test]
    fn no_prefix_of_a_streamed_reply_ever_shows_the_block() {
        let text = message();
        let end = visible(&text, true);
        for cut in (0..=text.len()).filter(|cut| text.is_char_boundary(*cut)) {
            let shown = visible(&text[..cut], true);
            assert!(
                !shown.contains("traziel") && !shown.contains('{') && !shown.contains("<m"),
                "prefix {cut} leaked: {shown:?}"
            );
            assert!(
                end.starts_with(shown.trim_end()),
                "prefix {cut} jumped: {shown:?}"
            );
        }
        assert_eq!(end, "Here is the plan.\n\nPress Start.");
    }

    #[test]
    fn a_tag_split_across_chunks_is_held_back_while_streaming_only() {
        for partial in ["<", "<traziel", "<traziel_orchestration"] {
            let text = format!("Plan.\n{partial}");
            assert_eq!(visible(&text, true), "Plan.\n");
            assert_eq!(
                visible(&text, false),
                text,
                "a finished reply keeps its text"
            );
        }
        assert_eq!(visible("Plan <traziel_x", true), "Plan <traziel_x");
        assert_eq!(visible("a <b", true), "a <b");
    }

    #[test]
    fn a_cancelled_or_truncated_block_stays_hidden_and_incomplete() {
        let text = "Plan.\n<traziel_orchestration>\n{\"title\":\"T\",\"tas".to_owned();
        let split = split(&text, TAGS, false);
        assert_eq!(split.visible, "Plan.\n");
        assert_eq!(split.blocks.len(), 1);
        assert!(!split.blocks[0].complete);
        assert_eq!(split.blocks[0].raw(), &text["Plan.\n".len()..]);
        // Only the tag so far, as on the first fragment.
        let split = super::split("Plan.\n<traziel_orchestration>", TAGS, true);
        assert_eq!(split.visible, "Plan.\n");
        assert!(!split.blocks[0].complete);
    }

    #[test]
    fn a_complete_block_with_an_invalid_body_is_still_internal() {
        let split = split(
            "Ok <traziel_orchestration>not json</traziel_orchestration> done",
            TAGS,
            false,
        );
        assert_eq!(split.visible, "Ok done");
        assert_eq!(split.blocks[0].body, "not json");
    }

    #[test]
    fn quoted_tags_in_code_stay_intact() {
        for text in [
            "Wrap it in `<traziel_orchestration>` tags.",
            "Use ``<traziel_orchestration>{}</traziel_orchestration>`` here.",
            "Example:\n```xml\n<traziel_orchestration>{\"a\":1}</traziel_orchestration>\n```\nDone.",
            "~~~\n<traziel_orchestration>\n~~~\nafter",
            "    indented\n```\n<traziel_orchestration>\n```",
        ] {
            let split = split(text, TAGS, false);
            assert_eq!(split.visible, text);
            assert!(split.blocks.is_empty(), "{text}");
            assert_eq!(visible(text, true), text);
        }
    }

    #[test]
    fn a_mention_in_prose_is_not_a_block_unless_it_closes_or_starts_json() {
        let text = "The model writes <traziel_orchestration> to start a plan.";
        assert_eq!(visible(text, true), text);
        assert_eq!(visible(text, false), text);
        // A fence outside the block does not hide the real block that follows.
        let text = format!(
            "```rust\nlet a = 1;\n```\n<traziel_orchestration>{PLAN}</traziel_orchestration>"
        );
        assert_eq!(visible(&text, false).trim_end(), "```rust\nlet a = 1;\n```");
    }

    #[test]
    fn code_after_the_block_and_several_blocks_are_kept_in_order() {
        let text = format!(
            "A\n<traziel_orchestration>{PLAN}</traziel_orchestration>\nB `<traziel_orchestration>` C\n<traziel_orchestration>{{}}</traziel_orchestration>"
        );
        let split = split(&text, TAGS, false);
        assert_eq!(
            split.visible.trim_end(),
            "A\n\nB `<traziel_orchestration>` C"
        );
        assert_eq!(split.blocks.len(), 2);
    }

    #[test]
    fn a_block_in_the_middle_of_a_sentence_leaves_one_space() {
        assert_eq!(
            visible(
                "before <traziel_orchestration>{}</traziel_orchestration> after",
                false
            ),
            "before after"
        );
    }

    #[test]
    fn another_tag_can_be_registered_without_a_new_parser() {
        let text = "x <traziel_workflow>{\"a\":1}</traziel_workflow> y";
        assert_eq!(split(text, &["traziel_workflow"], false).visible, "x y");
        assert_eq!(
            visible(text, false),
            text,
            "unregistered tags are plain text"
        );
    }

    #[test]
    fn a_reload_shows_what_the_stream_showed() {
        for text in [message(), "Plan.\n<traziel_orchestration>{\"ti".to_owned()] {
            assert_eq!(visible(&text, true), visible(&text, false));
        }
    }
}
