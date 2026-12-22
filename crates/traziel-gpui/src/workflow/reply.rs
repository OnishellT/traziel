//! A model's reply read for what the workflow asked of it. The block is found
//! with the same splitter the transcript uses, so a quoted tag in prose is
//! ignored; a block that did not close, did not parse or did not pass the
//! core's checks is a short error with its detail, never an action.
use crate::internal_block::{self, Block};
use traziel_core::workflow::audit::{self, AUDIT_TAG, AuditDraft};
use traziel_core::workflow::flow::{
    self, CONTRACT_TAG, ContractDraft, DOCS_TAG, DocsDraft, PLAN_TAG, QUESTIONS_TAG, QuestionDraft,
    REVIEW_TAG, ReviewDraft, VERDICT_TAG, VerdictDraft,
};

#[derive(Clone, Debug)]
pub(crate) enum Reply {
    Questions(Vec<QuestionDraft>),
    Contract(Box<ContractDraft>),
    Review(ReviewDraft),
    /// Step 10: the independent verifier's verdict on one ticket version.
    Verdict(VerdictDraft),
    /// Step 12: the Librarian's report.
    Docs(DocsDraft),
    /// Steps 11 and 14: the review of the whole result.
    Audit(AuditDraft),
    Plan(
        traziel_core::orchestration::Plan,
        Vec<(String, Vec<String>)>,
    ),
}

/// What the turn was asked to produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expect {
    /// Questions or the contract.
    Design,
    Review,
    Verdict,
    Docs,
    Audit,
    Plan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub brief: String,
    pub detail: String,
}
fn failure(brief: &str, detail: impl Into<String>) -> Failure {
    Failure {
        brief: brief.into(),
        detail: detail.into(),
    }
}

pub(crate) fn read(text: &str, expect: Expect) -> Result<Reply, Failure> {
    let split = internal_block::split(text, internal_block::TAGS, false);
    let wanted: &[&str] = match expect {
        Expect::Design => &[QUESTIONS_TAG, CONTRACT_TAG],
        Expect::Review => &[REVIEW_TAG],
        Expect::Verdict => &[VERDICT_TAG],
        Expect::Docs => &[DOCS_TAG],
        Expect::Audit => &[AUDIT_TAG],
        Expect::Plan => &[PLAN_TAG],
    };
    let blocks: Vec<&Block> = split
        .blocks
        .iter()
        .filter(|b| wanted.contains(&b.tag))
        .collect();
    let (what, retry) = match expect {
        Expect::Design => ("The proposal", "Retry to ask again."),
        Expect::Review => ("The review", "Retry to ask the reviewer again."),
        Expect::Verdict => ("The verdict", "Retry to ask the verifier again."),
        Expect::Docs => ("The documents report", "Retry to ask the Librarian again."),
        Expect::Audit => ("The final review", "Retry to ask the reviewer again."),
        Expect::Plan => ("The ticket plan", "Retry to plan again."),
    };
    if blocks.iter().any(|b| !b.complete) && !blocks.iter().any(|b| b.complete) {
        return Err(failure(
            &format!("{what} was cut off before it was complete"),
            format!("The reply ended before the closing tag, so nothing was recorded. {retry}"),
        ));
    }
    // Questions come before a contract: a model that asks has not decided yet.
    let block = wanted
        .iter()
        .find_map(|tag| blocks.iter().find(|b| b.tag == *tag && b.complete))
        .ok_or_else(|| {
            failure(
                &format!("{what} was missing"),
                format!("The reply had no complete block. {retry}"),
            )
        })?;
    let invalid = |detail: String| failure(&format!("{what} could not be used"), detail);
    let raw = block.raw();
    match block.tag {
        QUESTIONS_TAG => flow::parse_questions(&raw)
            .map(Reply::Questions)
            .map_err(invalid),
        CONTRACT_TAG => flow::parse_contract(&raw)
            .map(|c| Reply::Contract(Box::new(c)))
            .map_err(invalid),
        REVIEW_TAG => flow::parse_review(&raw).map(Reply::Review).map_err(invalid),
        VERDICT_TAG => flow::parse_verdict(&raw)
            .map(Reply::Verdict)
            .map_err(invalid),
        DOCS_TAG => flow::parse_docs(&raw).map(Reply::Docs).map_err(invalid),
        AUDIT_TAG => audit::parse(&raw).map(Reply::Audit).map_err(invalid),
        _ => flow::parse_plan(&raw)
            .map(|(plan, covers)| Reply::Plan(plan, covers))
            .map_err(invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CONTRACT: &str = r#"{"will_do":["Do it"],"how_checked":["Test it"],"requirements":[{"id":"R1","text":"x","source":"user"}]}"#;
    const QUESTIONS: &str = r#"[{"text":"Which?","recommended":"A"}]"#;

    fn tagged(tag: &str, body: &str) -> String {
        format!("Explanation.\n<{tag}>{body}</{tag}>\n")
    }

    #[test]
    fn a_complete_block_is_read_and_questions_win_over_a_contract() {
        let text = format!(
            "{}{}",
            tagged(CONTRACT_TAG, CONTRACT),
            tagged(QUESTIONS_TAG, QUESTIONS)
        );
        assert!(matches!(
            read(&text, Expect::Design),
            Ok(Reply::Questions(q)) if q.len() == 1
        ));
        assert!(matches!(
            read(&tagged(CONTRACT_TAG, CONTRACT), Expect::Design),
            Ok(Reply::Contract(_))
        ));
    }

    #[test]
    fn a_tag_quoted_in_prose_or_code_is_not_a_block() {
        for text in [
            format!("Wrap it in `<{CONTRACT_TAG}>` tags."),
            format!("```\n<{CONTRACT_TAG}>{CONTRACT}</{CONTRACT_TAG}>\n```"),
        ] {
            let error = read(&text, Expect::Design).unwrap_err();
            assert!(error.brief.contains("missing"), "{error:?}");
        }
    }

    const VERDICT: &str = r#"{"ticket":"a","fingerprint":"fp","verdict":"PASS","report":"ok"}"#;

    #[test]
    fn a_verdict_and_a_documents_report_are_read_split_cut_off_or_invalid() {
        let tagged = tagged(VERDICT_TAG, VERDICT);
        assert!(matches!(
            read(&tagged, Expect::Verdict),
            Ok(Reply::Verdict(v)) if v.pass && v.ticket == "a"
        ));
        // A verdict is not read as a review, nor the other way round.
        assert!(read(&tagged, Expect::Review).is_err());
        let docs = self::tagged(DOCS_TAG, r#"{"status":"RECONCILED","files":["a.md"]}"#);
        assert!(matches!(
            read(&docs, Expect::Docs),
            Ok(Reply::Docs(d)) if d.reconciled
        ));
        assert!(read(&docs, Expect::Verdict).is_err());
        // Cut off: nothing is recorded, whatever the part says.
        let cut = format!("ok\n<{VERDICT_TAG}>{}", &VERDICT[..40]);
        assert!(
            read(&cut, Expect::Verdict)
                .unwrap_err()
                .brief
                .contains("cut off")
        );
        // Invalid: a short error with its detail.
        let invalid = self::tagged(
            VERDICT_TAG,
            r#"{"ticket":"a","fingerprint":"fp","verdict":"FAIL"}"#,
        );
        let error = read(&invalid, Expect::Verdict).unwrap_err();
        assert!(error.brief.contains("could not be used") && error.detail.contains("FAIL"));
        // A tag quoted in prose is not a block.
        let quoted = format!("Close with `<{VERDICT_TAG}>` tags.");
        assert!(
            read(&quoted, Expect::Verdict)
                .unwrap_err()
                .brief
                .contains("missing")
        );
    }

    #[test]
    fn the_final_review_is_read_only_when_it_is_the_one_expected() {
        const AUDIT: &str =
            r#"{"fingerprint":"f1","integration":"PASS","report":"It works together."}"#;
        let audit = tagged(AUDIT_TAG, AUDIT);
        assert!(matches!(
            read(&audit, Expect::Audit),
            Ok(Reply::Audit(a)) if a.pass && a.fingerprint == "f1"
        ));
        assert!(read(&audit, Expect::Verdict).is_err());
        let silent = tagged(AUDIT_TAG, &AUDIT.replace("It works together.", ""));
        assert!(
            read(&silent, Expect::Audit).is_err(),
            "no report, no review"
        );
    }

    #[test]
    fn a_cut_off_or_invalid_block_is_an_error_with_detail_and_never_a_reply() {
        let cut = format!("Text\n<{CONTRACT_TAG}>{}", &CONTRACT[..30]);
        assert!(
            read(&cut, Expect::Design)
                .unwrap_err()
                .brief
                .contains("cut off")
        );
        let invalid = tagged(CONTRACT_TAG, r#"{"will_do":[]}"#);
        let error = read(&invalid, Expect::Design).unwrap_err();
        assert!(error.brief.contains("could not be used") && !error.detail.is_empty());
        // The wrong kind of block for the turn is not accepted either.
        assert!(
            read(
                &tagged(REVIEW_TAG, r#"{"hash":"h","decision":"PASS"}"#),
                Expect::Design
            )
            .is_err()
        );
        assert!(matches!(
            read(&tagged(REVIEW_TAG, r#"{"hash":"h","decision":"PASS"}"#), Expect::Review),
            Ok(Reply::Review(r)) if r.hash == "h"
        ));
    }
}
