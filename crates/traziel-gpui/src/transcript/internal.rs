//! What stands in the history for an internal block the reply carried: a
//! compact line for the plan, and, once its run ended, one summary with the
//! result and the failures. The block's own text is never shown.
use super::{Body, TranscriptView};
use crate::conversation::orchestrator_panel::{
    Group, OpenAgent, OpenReview, Run, Tone, status_label, text, tone_color,
};
use crate::internal_block::{self, Block};
use crate::theme::*;
use gpui::{AnyElement, Context, Role, div, prelude::*, px, rgb};
use std::sync::Arc;
use traziel_core::workflow::standing::Stage;

/// Identifies the closed workflow run's summary (no message carries it).
const WORKFLOW_SUMMARY: usize = 1 << 32;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Notice {
    /// The block is still arriving.
    Preparing,
    /// The reply ended before the block did.
    Incomplete,
    Invalid(String),
    Plan {
        title: String,
        tasks: usize,
    },
    /// A questions, contract, review, verdict or documents block of the
    /// engineering workflow: the
    /// block stays hidden; the card above the composer shows its content.
    Workflow {
        label: &'static str,
        cut: bool,
    },
}

fn workflow_label(tag: &str, streaming: bool) -> &'static str {
    use traziel_core::workflow::flow::{CONTRACT_TAG, DOCS_TAG, QUESTIONS_TAG, VERDICT_TAG};
    match (tag, streaming) {
        (QUESTIONS_TAG, true) => "Preparing a question…",
        (QUESTIONS_TAG, false) => "Asked a question",
        (CONTRACT_TAG, true) => "Preparing the contract…",
        (CONTRACT_TAG, false) => "Proposed a contract",
        (VERDICT_TAG, true) => "Preparing the verdict…",
        (VERDICT_TAG, false) => "Gave a verdict",
        (DOCS_TAG, true) => "Preparing the documents report…",
        (DOCS_TAG, false) => "Reconciled the documents",
        (_, true) => "Preparing the review…",
        (_, false) => "Reviewed the contract",
    }
}

/// One notice per block, in the order the reply wrote them.
pub(super) fn notices(blocks: &[Block], streaming: bool) -> Vec<Notice> {
    blocks
        .iter()
        .map(|block| {
            if internal_block::is_workflow(block.tag) {
                return Notice::Workflow {
                    label: workflow_label(block.tag, !block.complete && streaming),
                    cut: !block.complete && !streaming,
                };
            }
            if !block.complete {
                return if streaming {
                    Notice::Preparing
                } else {
                    Notice::Incomplete
                };
            }
            match traziel_core::orchestration::parse(&block.raw()) {
                Ok(plan) => Notice::Plan {
                    title: plan.title.lines().next().unwrap_or_default().to_owned(),
                    tasks: plan.tasks.len(),
                },
                Err(error) => Notice::Invalid(error),
            }
        })
        .collect()
}

/// The reply as the reader sees it, and the notices for what was set apart.
pub(super) fn visible(text: String, streaming: bool) -> (String, Vec<Notice>) {
    let split = internal_block::split(&text, internal_block::TAGS, streaming);
    if split.blocks.is_empty() {
        // A streamed reply may end in the start of a tag (`<traziel_or`): it
        // is held back until the next chunk shows what it is.
        return match split.visible {
            std::borrow::Cow::Borrowed(_) => (text, Vec::new()),
            std::borrow::Cow::Owned(held) => (held, Vec::new()),
        };
    }
    let notices = notices(&split.blocks, streaming);
    (split.visible.into_owned(), notices)
}

impl TranscriptView {
    /// The finished run the plan's line turns into a summary of.
    pub(crate) fn set_orchestration(&mut self, run: Option<Arc<Run>>, cx: &mut Context<Self>) {
        if self.orchestration == run {
            return;
        }
        self.orchestration = run;
        self.remeasure_notices();
        // A workflow run has no plan message: its summary closes the history.
        let footer = self.footer_ix();
        self.list.remeasure_items(footer..footer + 1);
        cx.notify();
    }

    /// A closed workflow run leaves one compact summary at the end of the
    /// history (the delivery report and the errors one click away); a plan
    /// run's summary stays on the plan's own line.
    pub(super) fn workflow_summary(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let run = self.orchestration.clone().filter(|r| r.review.is_some())?;
        // A plan line in the history already shows this run.
        if self
            .rows
            .iter()
            .any(|row| matches!(&row.body, Body::Internal(n) if matches!(**n, Notice::Plan { .. })))
        {
            return None;
        }
        let footer = self.footer_ix();
        Some(self.run_summary(footer, WORKFLOW_SUMMARY, &run, cx))
    }

    fn remeasure_notices(&mut self) {
        for (ix, row) in self.rows.iter().enumerate() {
            if matches!(row.body, Body::Internal(_)) {
                self.list.remeasure_items(ix..ix + 1);
            }
        }
    }

    fn toggle_notice(&mut self, message: usize, ix: usize, cx: &mut Context<Self>) {
        if !self.open_notices.remove(&message) {
            self.open_notices.insert(message);
        }
        self.list.pause_following_tail();
        self.list.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    /// The text of the last request, for asking again.
    pub(crate) fn last_prompt_text(&self) -> Option<String> {
        let rows = self.source_rows();
        let start = rows
            .iter()
            .rposition(|row| row.role == "user" && row.first)?;
        let text: String = rows[start..]
            .iter()
            .take_while(|row| row.role == "user")
            .map(|row| row.text.as_str())
            .collect();
        let text = match traziel_core::transcript::answer::decode(&text) {
            Some((_, answer)) => answer.to_owned(),
            None => text,
        };
        (!text.trim().is_empty()).then_some(text)
    }

    pub(super) fn internal_row(
        &mut self,
        ix: usize,
        message: usize,
        notice: &Notice,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let latest = !self.rows[ix + 1..].iter().any(
            |row| matches!(&row.body, Body::Internal(n) if matches!(**n, Notice::Plan { .. })),
        );
        let line = |glyph: &'static str, color: gpui::Hsla, label: String| {
            div()
                .w_full()
                .min_w_0()
                .my_1()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(content(0.5))
                .child(icon(glyph, 14.).flex_shrink_0().text_color(color))
                .child(div().min_w_0().flex_1().truncate().child(label))
        };
        match notice {
            Notice::Preparing => line("share", content(0.5), text::preparing().into())
                .id(("internal-block", message))
                .role(Role::Status)
                .into_any_element(),
            Notice::Incomplete => line(
                "circle-alert",
                rgb(0xfbbf24).into(),
                "The plan was cut off. Nothing was started.".into(),
            )
            .id(("internal-block", message))
            .into_any_element(),
            Notice::Invalid(error) => line(
                "circle-alert",
                rgb(0xfbbf24).into(),
                format!("{}: {error}", text::PLAN_ERROR),
            )
            .id(("internal-block", message))
            .into_any_element(),
            Notice::Workflow { label, cut: false } => line("share", content(0.5), (*label).into())
                .id(("internal-block", message))
                .role(Role::Status)
                .into_any_element(),
            Notice::Workflow { cut: true, .. } => line(
                "circle-alert",
                rgb(0xfbbf24).into(),
                "The proposal was cut off. Nothing was recorded.".into(),
            )
            .id(("internal-block", message))
            .into_any_element(),
            Notice::Plan { title, tasks } => match self.orchestration.clone().filter(|_| latest) {
                Some(run) => self.run_summary(ix, message, &run, cx),
                None => line(
                    "share",
                    gpui::Hsla::from(rgb(0xf4a8ff)).opacity(0.8),
                    format!("{title} · {}", text::tasks(*tasks)),
                )
                .id(("internal-block", message))
                .into_any_element(),
            },
        }
    }

    /// The ended run: counts at a glance, each agent's chat and each failure
    /// one click away. The final report is the reply that follows.
    fn run_summary(
        &mut self,
        ix: usize,
        message: usize,
        run: &Run,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let counts = run.counts();
        let open = self.open_notices.contains(&message);
        let problems = counts.failed + counts.blocked;
        // Stopped or cut short: nothing failed, but it is not a finished run.
        let unfinished = problems == 0 && counts.done < counts.total;
        let tone = if problems > 0 {
            Tone::Failure
        } else {
            Tone::Normal
        };
        let mut label = text::progress(counts.done, counts.total);
        if counts.failed > 0 {
            label.push_str(&format!(" · {} failed", counts.failed));
        }
        if counts.blocked > 0 {
            label.push_str(&format!(" · {} not run", counts.blocked));
        }
        if unfinished {
            label.push_str(" · stopped before it finished");
        }
        // An engineering run says where its delivery stands: verified tickets
        // alone are not a finished run.
        let accepted = run
            .standing
            .as_ref()
            .is_none_or(|s| s.stage == Stage::Accepted);
        if let Some(standing) = &run.standing {
            label = format!("{} · {}", standing.line(), standing.detail);
        }
        let unfinished = unfinished || !accepted;
        // What failed on the way to an accepted delivery was solved.
        let problems = if run.standing.is_some() { 0 } else { problems };
        let header = div()
            .id(("orchestration-result", message))
            .debug_selector(|| "orchestration-result".into())
            .role(Role::Button)
            .aria_label(format!("Orchestration: {label}"))
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .min_h(px(32.))
            .px_2p5()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .hover(|s| s.bg(content(0.04)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_notice(message, ix, cx)))
            .child(
                icon(
                    if problems > 0 || unfinished {
                        "circle-alert"
                    } else {
                        "check"
                    },
                    14.,
                )
                .flex_shrink_0()
                .text_color(if problems > 0 {
                    tone_color(tone)
                } else if unfinished {
                    content(0.5)
                } else {
                    rgb(0x34d399).into()
                }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(content(0.85))
                    .child("Orchestration"),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(if problems > 0 {
                        tone_color(tone)
                    } else {
                        content(0.5)
                    })
                    .child(label),
            )
            .children(run.review.clone().map(|review| {
                div()
                    .id(("orchestration-result-delivery", message))
                    .debug_selector(|| "orchestration-result-delivery".into())
                    .role(Role::Button)
                    .aria_label("Open the delivery report")
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .flex_shrink_0()
                    .rounded_md()
                    .px(px(6.))
                    .text_size(px(12.))
                    .text_color(content(0.7))
                    .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        window.dispatch_action(
                            Box::new(OpenReview {
                                run: review.clone(),
                            }),
                            cx,
                        )
                    })
                    .child("Delivery report")
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .text_color(content(0.45))
                    .child(text::DETAILS),
            )
            .child(
                icon(if open { "chevron-up" } else { "chevron-down-2" }, 12.)
                    .flex_shrink_0()
                    .text_color(content(0.45)),
            );
        let mut card = div()
            .w_full()
            .min_w_0()
            .my_1()
            .rounded(px(10.))
            .border_1()
            .border_color(content(0.1))
            .bg(content(0.035))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header);
        if open {
            let groups = run.grouped();
            card = card.child(
                div()
                    .id(("orchestration-result-list", message))
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(content(0.06))
                    .py_1()
                    .children(
                        [
                            Group::Attention,
                            Group::Running,
                            Group::Waiting,
                            Group::Done,
                        ]
                        .into_iter()
                        .flat_map(|group| groups[group as usize].clone())
                        .map(|task_ix| {
                            let task = &run.summary.tasks[task_ix];
                            let detail = run
                                .agents
                                .get(task_ix)
                                .map(|agent| agent.detail.trim().to_owned())
                                .unwrap_or_default();
                            // Who worked and what held it back, kept with the result.
                            let who = run
                                .agents
                                .get(task_ix)
                                .map(|agent| agent.worker.clone())
                                .filter(|worker| !worker.is_empty())
                                .or_else(|| task.role.clone())
                                .into_iter()
                                .chain(task.blocker.clone())
                                .filter(|part| !part.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · ");
                            let detail = [who, detail]
                                .into_iter()
                                .filter(|part| !part.is_empty())
                                .collect::<Vec<_>>()
                                .join("\n");
                            let color = match run.group(task_ix) {
                                Group::Attention => rgb(0xf87171).into(),
                                Group::Done => rgb(0x34d399).into(),
                                _ => content(0.45),
                            };
                            let glyph = match run.group(task_ix) {
                                Group::Attention => "circle-alert",
                                Group::Done => "check",
                                _ => "circle-dashed-hi",
                            };
                            let session = task.session;
                            div()
                                .id(("orchestration-result-agent", message * 64 + task_ix))
                                .role(Role::Button)
                                .aria_label(format!(
                                    "{}: {}",
                                    task.title,
                                    status_label(task, false, false)
                                ))
                                .when(session.is_some(), |d| {
                                    d.focusable()
                                        .tab_stop(true)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(content(0.05)))
                                })
                                .px_2p5()
                                .py_1()
                                .flex()
                                .flex_col()
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    if let Some(session) = session {
                                        window.dispatch_action(Box::new(OpenAgent { session }), cx);
                                    }
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .text_size(px(12.))
                                        .child(icon(glyph, 12.).flex_shrink_0().text_color(color))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .text_color(content(0.8))
                                                .child(task.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(color)
                                                .child(status_label(task, false, false)),
                                        )
                                        .when(session.is_some(), |d| {
                                            d.child(
                                                icon("external-link", 12.)
                                                    .flex_shrink_0()
                                                    .text_color(content(0.4)),
                                            )
                                        }),
                                )
                                .when(!detail.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .pl(px(20.))
                                            .text_size(px(11.))
                                            .line_height(px(16.))
                                            .max_h(px(64.))
                                            .overflow_hidden()
                                            .text_color(content(0.5))
                                            .child(detail),
                                    )
                                })
                        }),
                    ),
            );
        }
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, TestAppContext, WindowBounds, WindowOptions, point, size};
    use traziel_core::transcript::Row;

    fn row(role: &str, text: &str) -> Row {
        Row {
            role: role.into(),
            text: text.into(),
            first: true,
            sent_at: None,
        }
    }

    fn chat(cx: &mut TestAppContext) -> gpui::WindowHandle<TranscriptView> {
        cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(900.), px(600.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|_| {
                        let mut view = TranscriptView::new();
                        view.smooth_reveal = false;
                        view
                    })
                },
            )
            .unwrap()
        })
    }

    /// Everything the reader could see in the rows, as text.
    fn shown(view: &TranscriptView) -> String {
        view.rows
            .iter()
            .map(|row| match &row.body {
                Body::Markdown(md) => crate::markdown::row_text(md),
                Body::Plain(text) => text.to_string(),
                Body::Internal(notice) => format!("[{notice:?}]"),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn reply() -> String {
        format!(
            "I looked at it.\n\n<traziel_orchestration>{PLAN}</traziel_orchestration>\n\nPress Start."
        )
    }

    #[gpui::test]
    fn the_block_never_shows_while_streaming_split_anywhere_nor_after_a_reload(
        cx: &mut TestAppContext,
    ) {
        let window = chat(cx);
        let text = reply();
        window
            .update(cx, |view, _, cx| {
                view.patch(0, vec![row("user", "Plan it")], cx);
                view.streaming(true, cx);
            })
            .unwrap();
        // Every cut, so a tag or its JSON split across chunks at any byte.
        for cut in (1..=text.len()).filter(|cut| text.is_char_boundary(*cut)) {
            window
                .update(cx, |view, _, cx| {
                    view.patch(1, vec![row("assistant", &text[..cut])], cx);
                })
                .unwrap();
            cx.refresh().unwrap();
            window
                .update(cx, |view, _, _| {
                    let seen = shown(view);
                    assert!(
                        !seen.contains("traziel_")
                            && !seen.contains("\"tasks\"")
                            && !seen.contains("<mono"),
                        "cut {cut} leaked: {seen:?}"
                    );
                })
                .unwrap();
        }
        window
            .update(cx, |view, _, cx| view.streaming(false, cx))
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |view, _, _| {
                let seen = shown(view);
                assert!(seen.contains("I looked at it.") && seen.contains("Press Start."));
                assert!(seen.contains("Plan { title: \"Ship it\""), "{seen}");
                assert_eq!(
                    view.rows
                        .iter()
                        .filter(|r| matches!(r.body, Body::Internal(_)))
                        .count(),
                    1
                );
            })
            .unwrap();
        // Reopening the chat rebuilds it from the stored reply alone.
        let reopened = chat(cx);
        reopened
            .update(cx, |view, _, cx| {
                view.patch(0, vec![row("user", "Plan it"), row("assistant", &text)], cx);
            })
            .unwrap();
        cx.refresh().unwrap();
        reopened
            .update(cx, |view, _, _| {
                let seen = shown(view);
                assert!(
                    !seen.contains("traziel_") && !seen.contains("\"tasks\""),
                    "{seen}"
                );
                assert!(seen.contains("I looked at it."));
                // The engine still has the whole reply.
                assert!(
                    view.source_rows()[1]
                        .text
                        .contains("<traziel_orchestration>")
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn an_answer_shows_under_its_question_and_never_as_a_bare_message(cx: &mut TestAppContext) {
        let window = chat(cx);
        let saved = traziel_core::transcript::answer::encode("Which folder?", "a new one");
        window
            .update(cx, |view, _, cx| {
                view.patch(0, vec![row("user", "Plan it"), row("user", &saved)], cx);
            })
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |view, _, _| {
                assert_eq!(shown(view), "Plan it\na new one");
                let asked: Vec<_> = view.messages.iter().map(|m| m.question.clone()).collect();
                assert_eq!(asked, [None, Some("Which folder?".into())]);
            })
            .unwrap();
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let question = cx.debug_bounds("answered-question").unwrap();
        assert!(question.size.height > px(0.));
    }

    #[gpui::test]
    fn a_cancelled_reply_and_an_invalid_plan_are_short_notices_and_quoted_tags_stay(
        cx: &mut TestAppContext,
    ) {
        let window = chat(cx);
        let cut = "Starting.\n<traziel_orchestration>{\"title\":\"T\",\"ta";
        let quoted = "Wrap it in `<traziel_orchestration>` and show:\n\n```xml\n<traziel_orchestration>{}</traziel_orchestration>\n```";
        let invalid = "Hmm <traziel_orchestration>{\"title\":\"\"}</traziel_orchestration> done";
        window
            .update(cx, |view, _, cx| {
                view.patch(
                    0,
                    vec![
                        row("user", "a"),
                        row("assistant", cut),
                        row("user", "b"),
                        row("assistant", quoted),
                        row("user", "c"),
                        row("assistant", invalid),
                    ],
                    cx,
                );
            })
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |view, _, _| {
                let notices: Vec<_> = view
                    .rows
                    .iter()
                    .filter_map(|r| match &r.body {
                        Body::Internal(n) => Some((**n).clone()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(notices.len(), 2);
                assert_eq!(notices[0], Notice::Incomplete);
                assert!(matches!(notices[1], Notice::Invalid(_)));
                let seen = shown(view);
                assert!(!seen.contains("\"ta"), "{seen}");
                assert!(seen.contains("Starting."));
                assert!(seen.contains("Hmm") && seen.contains("done"));
                // The reply that only quotes the tag is shown whole.
                assert!(
                    seen.contains("<traziel_orchestration>{}</traziel_orchestration>"),
                    "{seen}"
                );
                assert!(
                    seen.contains("`<traziel_orchestration>`")
                        || seen.contains("<traziel_orchestration>")
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_finished_run_replaces_the_plan_line_and_opens_with_its_failures(
        cx: &mut TestAppContext,
    ) {
        let window = chat(cx);
        let text = reply();
        let mut run = Run::default();
        run.summary.tasks = ["completed", "failed", "blocked"]
            .iter()
            .enumerate()
            .map(|(ix, status)| traziel_core::orchestration::SummaryTask {
                session: Some(ix as i64),
                title: format!("Task {ix}"),
                status: (*status).into(),
                ..Default::default()
            })
            .collect();
        window
            .update(cx, |view, _, cx| {
                view.patch(0, vec![row("user", "Plan it"), row("assistant", &text)], cx);
                view.set_orchestration(Some(Arc::new(run)), cx);
            })
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |view, _, _| {
                assert!(view.orchestration.is_some());
                assert!(view.open_notices.is_empty(), "compact until opened");
            })
            .unwrap();
        let _ = window.update(cx, |view, _, cx| {
            let message = view
                .rows
                .iter()
                .find(|r| matches!(r.body, Body::Internal(_)))
                .unwrap()
                .message;
            let ix = view
                .rows
                .iter()
                .position(|r| matches!(r.body, Body::Internal(_)))
                .unwrap();
            view.toggle_notice(message, ix, cx);
            assert!(view.open_notices.contains(&message));
        });
        cx.refresh().unwrap();
    }

    const PLAN: &str = r#"{"title":"Ship it","summary":"S","tasks":[{"id":"a","title":"A","prompt":"P","files":["src"],"depends_on":[]}]}"#;

    #[test]
    fn a_reply_shows_its_text_and_one_notice_for_the_plan() {
        let text = format!("Done.\n<traziel_orchestration>{PLAN}</traziel_orchestration>");
        let (shown, notices) = visible(text, false);
        assert_eq!(shown.trim(), "Done.");
        assert_eq!(
            notices,
            vec![Notice::Plan {
                title: "Ship it".into(),
                tasks: 1
            }]
        );
    }

    #[test]
    fn an_arriving_block_is_preparing_and_a_cut_one_is_incomplete() {
        let text = "Plan.\n<traziel_orchestration>{\"ti".to_owned();
        assert_eq!(visible(text.clone(), true).1, vec![Notice::Preparing]);
        assert_eq!(visible(text, false).1, vec![Notice::Incomplete]);
    }

    #[test]
    fn an_invalid_block_carries_the_reason_and_a_normal_reply_is_untouched() {
        let (shown, notices) = visible(
            "x <traziel_orchestration>{}</traziel_orchestration>".into(),
            false,
        );
        assert_eq!(shown.trim_end(), "x");
        assert!(matches!(&notices[0], Notice::Invalid(e) if e.contains("Invalid task plan")));
        let quoted = "Write `<traziel_orchestration>` first.".to_owned();
        assert_eq!(visible(quoted.clone(), true), (quoted, Vec::new()));
    }
    #[test]
    fn workflow_blocks_are_hidden_from_the_first_fragment_and_never_parsed_as_plans() {
        let contract =
            "<traziel_workflow_contract>{\"will_do\":[\"x\"]}</traziel_workflow_contract>";
        let text = format!("Here is the contract.\n{contract}\nTell me what you think.");
        assert_eq!(
            visible(text.clone(), false).0,
            "Here is the contract.\n\nTell me what you think."
        );
        let (shown, notices) = visible(text.clone(), false);
        assert!(!shown.contains("traziel") && !shown.contains('{'));
        assert_eq!(
            notices,
            vec![Notice::Workflow {
                label: "Proposed a contract",
                cut: false
            }]
        );
        // Streamed: every prefix hides the tag and the JSON.
        for cut in (0..=text.len()).filter(|c| text.is_char_boundary(*c)) {
            let (shown, _) = visible(text[..cut].to_owned(), true);
            assert!(
                !shown.contains("<traziel") && !shown.contains("will_do"),
                "{shown:?}"
            );
        }
        let (_, notices) = visible("x\n<traziel_workflow_questions>[{\"te".into(), true);
        assert_eq!(
            notices,
            vec![Notice::Workflow {
                label: "Preparing a question…",
                cut: false
            }]
        );
        let (_, notices) = visible("x\n<traziel_workflow_review>{\"ha".into(), false);
        assert_eq!(
            notices,
            vec![Notice::Workflow {
                label: "Reviewed the contract",
                cut: true
            }]
        );
    }

    #[test]
    fn the_verdict_and_documents_blocks_are_hidden_while_streaming_and_after_a_reload() {
        for (tag, done, preparing) in [
            (
                "traziel_workflow_verdict",
                "Gave a verdict",
                "Preparing the verdict…",
            ),
            (
                "traziel_workflow_docs",
                "Reconciled the documents",
                "Preparing the documents report…",
            ),
        ] {
            let body = format!("<{tag}>{{\"ticket\":\"a\",\"verdict\":\"PASS\"}}</{tag}>");
            let text = format!("Checked it.\n{body}\nDone.");
            let (shown, notices) = visible(text.clone(), false);
            assert_eq!(shown, "Checked it.\n\nDone.");
            assert_eq!(
                notices,
                vec![Notice::Workflow {
                    label: done,
                    cut: false
                }]
            );
            for cut in (0..=text.len()).filter(|c| text.is_char_boundary(*c)) {
                let (shown, _) = visible(text[..cut].to_owned(), true);
                assert!(
                    !shown.contains("<traziel") && !shown.contains("ticket"),
                    "{shown:?}"
                );
            }
            let (_, notices) = visible(format!("x\n<{tag}>{{\"tic"), true);
            assert_eq!(
                notices,
                vec![Notice::Workflow {
                    label: preparing,
                    cut: false
                }]
            );
            let (_, notices) = visible(format!("x\n<{tag}>{{\"tic"), false);
            assert_eq!(
                notices,
                vec![Notice::Workflow {
                    label: done,
                    cut: true
                }]
            );
        }
    }

    #[test]
    fn a_normal_message_that_quotes_a_workflow_tag_stays_intact() {
        for text in [
            "Use `<traziel_workflow_contract>` to wrap it.",
            "The tag <traziel_workflow_review> starts the verdict.",
            "```\n<traziel_workflow_questions>[]</traziel_workflow_questions>\n```",
        ] {
            let (shown, notices) = visible(text.to_owned(), false);
            assert_eq!(shown, text);
            assert!(notices.is_empty());
            assert_eq!(visible(text.to_owned(), true).0, text);
        }
    }
}
